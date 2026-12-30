//! Observe a Rust unit after rustc analysis using Oven's exact invocation. Inspection stops before codegen;
//! compilation continues and publishes the same facts beside the native Loaf.

use incan_codegraph::artifact::{GraphArtifactError, GraphEncoder, graph_identities};
use incan_codegraph::{
    CODEGRAPH_SCHEMA_VERSION, CodegraphHeaderRecord, CodegraphLanguage, CodegraphMode, CodegraphPackage,
    CodegraphRecord,
};
use incan_frontend::library_manifest::{RustFactSetFiles, prepare_rust_fact_set};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use rustc_middle::ty::print::{with_no_trimmed_paths, with_no_visible_paths, with_resolve_crate_name};
use rustc_serialize::Encodable;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::rust_graph_records::GraphSignature;
use crate::rust_source_scope::SourceScope;

mod archive_names;

use archive_names::{NameTable, member_name};

/// Analyze a Rust invocation and publish only a complete checked graph. Failed analysis never creates a cache entry.
pub fn export(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    run(arguments, false)
}

/// Capture the same checked Rust facts while continuing through the unit's ordinary native compilation.
pub fn compile(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    run(arguments, true)
}

/// Run dependency discovery or binary code generation under an explicit source root.
pub fn compile_scoped(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [project, root, rustc_arguments @ ..] = arguments else {
        return Err("usage: --rust-scoped PROJECT SOURCE_ROOT RUSTC_ARGS...".into());
    };
    let scope = SourceScope::new(Path::new(project), Path::new(root))?;
    let (mixed, rustc_arguments) = match rustc_arguments {
        [flag, unit, args @ ..] if flag == "--incan-mixed-declarations" => {
            let plan = crate::rust_imports::mixed_dependency_declarations(unit, args)?;
            let (_, rustc_arguments) = incan_driver::sources::captured_source_options(args)?;
            (Some(plan), rustc_arguments)
        }
        _ => (None, rustc_arguments),
    };
    let mut callbacks = Observer {
        scope: Some(scope),
        mixed,
        ..Observer::default()
    };
    compile_rustc(rustc_arguments, &mut callbacks)
}

/// One observer serves inspection and compilation; the latter publishes a graph only after code generation succeeds.
fn run(arguments: &[String], codegen: bool) -> Result<(), Box<dyn std::error::Error>> {
    let [output, root, rustc_arguments @ ..] = arguments else {
        return Err("usage: --rust-codegraph OUTPUT ROOT RUSTC_ARGS...".into());
    };
    let (scope, rustc_arguments) = source_scope(root, rustc_arguments)?;
    let (environment, rustc_arguments) = session_environment(rustc_arguments)?;
    let mut callbacks = Observer {
        root: root.clone(),
        output: Some(PathBuf::from(output)),
        observation: None,
        codegen,
        environment,
        scope,
        mixed: None,
    };
    compile_rustc(rustc_arguments, &mut callbacks)?;
    let observation = callbacks.observation.ok_or("Rust analysis produced no graph")??;
    if codegen {
        canonicalize_rlib(rustc_arguments)?;
    }
    observation.publish()
}

/// Run the pinned compiler once with the selected source loader and optional checked graph observer.
fn compile_rustc(arguments: &[String], callbacks: &mut Observer) -> Result<(), Box<dyn std::error::Error>> {
    let refusal = if callbacks.output.is_some() {
        "Rust analysis failed; no graph was published"
    } else {
        "Rust compilation failed"
    };
    let mut args = vec!["incan-rustc-driver".to_owned()];
    args.extend_from_slice(arguments);
    let mut timing = crate::native_timing::Timing::requested();
    let capture = crate::native_timing::Capture::begin();
    let outcome = rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, callbacks));
    timing.mark("rust_compiler_returned");
    drop(capture);
    outcome.map_err(|_| refusal.into())
}

/// Separate Oven's source boundary from the exact arguments passed to rustc.
fn source_scope<'a>(
    project: &str,
    arguments: &'a [String],
) -> Result<(Option<SourceScope>, &'a [String]), Box<dyn std::error::Error>> {
    match arguments {
        [flag, root, remaining @ ..] if flag == "--incan-rust-source-root" => {
            Ok((Some(SourceScope::new(Path::new(project), Path::new(root))?), remaining))
        }
        _ => Ok((None, arguments)),
    }
}

/// Consume the names from the dependency scan. The disposable child carries the exact request environment, so
/// an absent input remains absent on rustc's fallback process lookup as well as in its session map.
fn session_environment(mut arguments: &[String]) -> Result<(Vec<(String, String)>, &[String]), String> {
    let mut selected = Vec::new();
    while let Some(flag) = arguments
        .first()
        .filter(|flag| *flag == "--incan-rust-session-environment")
    {
        let Some(name) = arguments.get(1) else {
            return Err(format!("{flag} requires an observed environment name"));
        };
        if let Ok(value) = std::env::var(name) {
            selected.push((name.clone(), value));
        }
        arguments = &arguments[2..];
    }
    Ok((selected, arguments))
}

/// Give rustc's code-generation members and their link metadata matching stable names before baking.
fn canonicalize_rlib(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = rlib_output(arguments)? else {
        return Ok(());
    };
    canonicalize_archive(&path)
        .map_err(|error| format!("cannot canonicalize Rust archive {}: {error}", path.display()).into())
}

/// Resolve the one rlib named by the ordinary rustc output arguments used for a local Rust library.
fn rlib_output(arguments: &[String]) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    let mut crate_name = None;
    let mut crate_type = None;
    let mut output_directory = None;
    let mut extra_filename = String::new();
    let mut previous = "";
    for argument in arguments {
        match previous {
            "--crate-name" => crate_name = Some(argument.as_str()),
            "--crate-type" => crate_type = Some(argument.as_str()),
            "--out-dir" => output_directory = Some(argument.as_str()),
            "-C" if argument.starts_with("extra-filename=") => {
                extra_filename = argument["extra-filename=".len()..].to_owned();
            }
            _ => {}
        }
        if let Some(value) = argument.strip_prefix("--crate-name=") {
            crate_name = Some(value);
        } else if let Some(value) = argument.strip_prefix("--crate-type=") {
            crate_type = Some(value);
        } else if let Some(value) = argument.strip_prefix("--out-dir=") {
            output_directory = Some(value);
        } else if let Some(value) = argument.strip_prefix("-Cextra-filename=") {
            extra_filename = value.to_owned();
        }
        previous = argument;
    }
    if !crate_type.is_some_and(|kind| kind.split(',').any(|kind| matches!(kind, "lib" | "rlib"))) {
        return Ok(None);
    }
    let crate_name = crate_name.ok_or("Rust library compilation names no crate")?;
    let output_directory = output_directory.ok_or("Rust library compilation names no output directory")?;
    Ok(Some(
        Path::new(output_directory).join(format!("lib{crate_name}{extra_filename}.rlib")),
    ))
}

const ARCHIVE_MAGIC: &[u8] = b"!<arch>\n";
const LINK_METADATA_NAME: &[u8] = b"lib.rmeta-link";

/// One size-preserving replacement in a rustc-produced archive.
struct ArchivePatch {
    offset: u64,
    replacement: Vec<u8>,
}

/// Canonicalize the Rust object names and the linker metadata that points at them. Both replacements preserve the
/// member sizes and offsets the archive's symbol tables record, in the BSD, GNU and Windows (COFF) forms alike: a
/// COFF archive's two linker members record member offsets and symbol names, never member names, so a rename of the
/// same length leaves both as they were.
fn canonicalize_archive(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut archive = OpenOptions::new().read(true).write(true).open(path)?;
    let mut magic = [0_u8; 8];
    archive.read_exact(&mut magic)?;
    if magic.as_slice() != ARCHIVE_MAGIC {
        return Err("rlib has no archive magic".into());
    }

    // ---- Member names and link metadata extent ----
    let mut names = BTreeMap::new();
    let mut link = None;
    let mut table = None;
    loop {
        let member_start = archive.stream_position()?;
        let mut header = [0_u8; 60];
        if archive.read(&mut header[..1])? == 0 {
            break;
        }
        archive.read_exact(&mut header[1..])?;
        if header[58..] != *b"`\n" {
            return Err("rlib has a malformed member header".into());
        }
        let size = std::str::from_utf8(&header[48..58])?.trim().parse::<u64>()?;
        let data_start = archive.stream_position()?;
        let next = data_start
            .checked_add(size)
            .and_then(|end| end.checked_add(size % 2))
            .ok_or("rlib member offset overflow")?;
        let name_field = std::str::from_utf8(&header[..16])?.trim();
        if name_field == "//" {
            let mut long_names = vec![0_u8; usize::try_from(size)?];
            archive.read_exact(&mut long_names)?;
            table = Some(NameTable::new(data_start, long_names)?);
            archive.seek(SeekFrom::Start(next))?;
            continue;
        }
        let member = member_name(&mut archive, name_field, data_start, size, table.as_ref())?;
        if member.name == LINK_METADATA_NAME {
            if link.replace((member_start, next - member_start)).is_some() {
                return Err("rlib repeats its link metadata member".into());
            }
        } else if let Some(offset) = member.offset.filter(|_| member.name.ends_with(b".rcgu.o")) {
            archive.seek(SeekFrom::Start(data_start + member.embedded))?;
            let digest = member_digest(&mut archive, size - member.embedded)?;
            let replacement = canonical_member_name(member.name.len(), &digest)?;
            if replacement != member.name {
                let original = String::from_utf8(member.name)?;
                if names.insert(original, ArchivePatch { offset, replacement }).is_some() {
                    return Err("rlib repeats a Rust object name".into());
                }
            }
        }
        archive.seek(SeekFrom::Start(next))?;
    }

    // ---- Complete the name mapping before writing any member ----
    if names.is_empty() {
        return Ok(());
    }
    let link_patch = link
        .map(|(start, bytes)| link_name_patch(&mut archive, path, start, bytes, &names))
        .transpose()?;
    for patch in names.into_values().chain(link_patch) {
        archive.seek(SeekFrom::Start(patch.offset))?;
        archive.write_all(&patch.replacement)?;
    }
    archive.sync_all()?;
    Ok(())
}

/// Read just the bounded metadata member through the pinned compiler's archive/section parser. Its encoded name
/// vector is replaced in place, so the surrounding object format and the archive symbol offsets stay intact.
fn link_name_patch(
    archive: &mut std::fs::File,
    path: &Path,
    start: u64,
    length: u64,
    names: &BTreeMap<String, ArchivePatch>,
) -> Result<ArchivePatch, Box<dyn std::error::Error>> {
    let end = start.checked_add(length).ok_or("rlib link metadata range overflow")?;
    if end > archive.metadata()?.len() {
        return Err("rlib link metadata extends past the end of its archive".into());
    }
    let length = usize::try_from(length)?
        .checked_add(ARCHIVE_MAGIC.len())
        .ok_or("rlib link metadata length overflow")?;
    let mut member = ARCHIVE_MAGIC.to_vec();
    member.resize(length, 0);
    archive.seek(SeekFrom::Start(start))?;
    archive.read_exact(&mut member[ARCHIVE_MAGIC.len()..])?;
    let mut linked = rustc_codegen_ssa::back::rmeta_link::read_from_data(&member, path)
        .ok_or("cannot decode rustc link metadata from its archive member")?;
    let original = encode_link_names(&linked.rust_object_files);
    for name in &mut linked.rust_object_files {
        if let Some(patch) = names.get(name) {
            *name = std::str::from_utf8(&patch.replacement)?.to_owned();
        }
    }
    let replacement = encode_link_names(&linked.rust_object_files);
    if original.len() != replacement.len() {
        return Err("canonical names change the encoded rustc link metadata length".into());
    }
    let mut matches = member[ARCHIVE_MAGIC.len()..]
        .windows(original.len())
        .enumerate()
        .filter(|(_, window)| *window == original.as_slice());
    let (within_member, _) = matches.next().ok_or("encoded rustc link metadata is missing")?;
    if matches.next().is_some() {
        return Err("encoded rustc link metadata is ambiguous".into());
    }
    let offset = start
        .checked_add(u64::try_from(within_member)?)
        .ok_or("rlib link metadata offset overflow")?;
    Ok(ArchivePatch { offset, replacement })
}

/// Encode the name vector and trailer using the pinned compiler's own link metadata format.
fn encode_link_names(names: &[String]) -> Vec<u8> {
    let mut encoder = rustc_serialize::opaque::mem_encoder::MemEncoder::new();
    names.encode(&mut encoder);
    let mut encoded = encoder.finish();
    encoded.extend_from_slice(rustc_serialize::opaque::MAGIC_END_BYTES);
    encoded
}

/// Hash exactly one archive member payload of `size` bytes, excluding its unstable extended filename.
///
/// A member larger than this host's address space is refused rather than hashed in part.
fn member_digest(archive: &mut std::fs::File, size: u64) -> Result<[u8; 32], std::io::Error> {
    let mut remaining = usize::try_from(size)
        .map_err(|_| std::io::Error::other(format!("archive member of {size} bytes exceeds this host's range")))?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let length = remaining.min(buffer.len());
        archive.read_exact(&mut buffer[..length])?;
        digest.update(&buffer[..length]);
        remaining -= length;
    }
    Ok(digest.finalize().into())
}

/// Fit a content-derived object name into the producer's existing extended-name allocation.
fn canonical_member_name(length: usize, digest: &[u8; 32]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    const PREFIX: &[u8] = b"incan-";
    const SUFFIX: &[u8] = b".rcgu.o";
    if length <= PREFIX.len() + SUFFIX.len() {
        return Err("rlib code-generation member name is too short to canonicalize".into());
    }
    let encoded = hex::encode(digest);
    let variable = length - PREFIX.len() - SUFFIX.len();
    let mut name = Vec::with_capacity(length);
    name.extend_from_slice(PREFIX);
    name.extend(encoded.as_bytes().iter().copied().cycle().take(variable));
    name.extend_from_slice(SUFFIX);
    Ok(name)
}

/// One graph product that remains unselected until its producer's native compilation succeeds.
struct StagedOutput {
    file: tempfile::NamedTempFile,
    destination: PathBuf,
}

impl StagedOutput {
    /// Stage privately on the same filesystem as the eventual published name.
    fn new(destination: PathBuf) -> Result<Self, String> {
        let parent = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file = tempfile::NamedTempFile::new_in(parent)
            .map_err(|error| format!("cannot stage Rust codegraph {}: {error}", destination.display()))?;
        Ok(Self { file, destination })
    }

    /// Select the staged output as one file after the native result is known.
    fn publish(self) -> Result<(), Box<dyn std::error::Error>> {
        crate::adapter::publish_staged(self.file, &self.destination)
            .map_err(|error| format!("cannot publish Rust codegraph {}: {error}", self.destination.display()))?;
        Ok(())
    }
}

/// The private graph and its checked Rust fact set, with no typed or encoded graph held through code generation.
pub(crate) struct StagedObservation {
    graph: StagedOutput,
    /// The set's files in publication order: records, receipt, marker.
    facts: Vec<StagedOutput>,
}

impl StagedObservation {
    /// Publish the fact set, its marker last, and then its graph, in the same order as the completed producer's
    /// previous writer.
    pub(crate) fn publish(self) -> Result<(), Box<dyn std::error::Error>> {
        for file in self.facts {
            file.publish()?;
        }
        self.graph.publish()
    }
}

/// Stage the Rust projection of a checked mixed unit through the same observer as Rust-only compilation.
pub(crate) fn stage_mixed(tcx: TyCtxt<'_>, project: &Path, output: &Path) -> Result<StagedObservation, String> {
    Observer {
        root: project.to_string_lossy().into_owned(),
        ..Observer::default()
    }
    .observe(tcx, output)
}

/// Stage the analysis products before the caller decides whether compilation continues through code generation.
#[derive(Default)]
struct Observer {
    root: String,
    output: Option<PathBuf>,
    observation: Option<Result<StagedObservation, String>>,
    /// Compilation continues only for an ordinary unit build; inspection remains analysis-only.
    codegen: bool,
    environment: Vec<(String, String)>,
    scope: Option<SourceScope>,
    mixed: Option<crate::rust_imports::MixedDependencyDeclarations>,
}

impl rustc_driver::Callbacks for Observer {
    /// Give hand-written Rust invocations the same opt-in phase diagnostics as Incan's native boundary.
    fn config(&mut self, config: &mut interface::Config) {
        if let Some(scope) = &self.scope {
            config.file_loader = Some(Box::new(scope.clone()));
        }
        for (name, value) in self.environment.drain(..) {
            config.opts.logical_env.entry(name).or_insert(value);
        }
        if let Some(mixed) = &mut self.mixed {
            config.opts.search_paths.retain(|path| {
                !mixed
                    .search
                    .iter()
                    .any(|held| held.kind == path.kind && held.dir == path.dir)
            });
            mixed.search.append(&mut config.opts.search_paths);
            config.opts.search_paths = std::mem::take(&mut mixed.search);
        }
        crate::native_timing::Timing::requested().configure(config);
        crate::cross_target::configure(config);
        if self.codegen {
            config.override_queries = Some(|_session, providers| crate::native_timing::provide_codegen(providers));
        }
    }

    /// Resolve the mixed declaration surface in the dependency-only invocation using the ordinary AST hook.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut rustc_ast::Crate,
    ) -> rustc_driver::Compilation {
        if let Some(written) = &self.mixed
            && let Err(error) = crate::declarations::mixed_items(
                krate,
                &written.written.plan,
                &compiler.sess.psess.attr_id_generator,
                None,
            )
        {
            compiler.sess.dcx().fatal(error.to_string());
        }
        rustc_driver::Compilation::Continue
    }

    /// Check selected include invocations before rustc can publish dep-info, metadata, or code.
    fn after_expansion(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        if let Some(scope) = &self.scope {
            crate::rust_source_reach::verify(tcx, scope);
        }
        if let Some(written) = &self.mixed
            && let Err(reason) = written.written.require_settled(tcx)
        {
            tcx.dcx().fatal(reason);
        }
        rustc_driver::Compilation::Continue
    }

    /// Check the crate's calls into Incan-lowered functions when it asks, then extract only after name resolution and
    /// type checking succeeded; method targets come from typeck results.
    fn after_analysis(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        crate::lowered_call_check::verify(tcx);
        let Some(output) = self.output.as_deref() else {
            return rustc_driver::Compilation::Continue;
        };
        let mut timing = crate::native_timing::Timing::requested();
        timing.mark("rust_analysis_complete");
        self.observation = Some({
            let _paths = crate::rust_facts::ObservationPaths::enter();
            self.observe(tcx, output)
        });
        timing.mark("rust_observation_staged");
        // Only staged files remain; return the observer's free pages before LLVM adds its own working set.
        incan_platform_clock::release_free_heap();
        timing.mark("rust_observation_released");
        if self.codegen && self.observation.as_ref().is_some_and(Result::is_ok) {
            rustc_driver::Compilation::Continue
        } else {
            rustc_driver::Compilation::Stop
        }
    }
}

impl Observer {
    /// Stage the declaration set and checked graph of this exact rustc session before code generation begins.
    fn observe(&self, tcx: TyCtxt<'_>, output: &Path) -> Result<StagedObservation, String> {
        let mut graph = vec![CodegraphRecord::Header(CodegraphHeaderRecord {
            schema_version: CODEGRAPH_SCHEMA_VERSION,
            compiler_version: incan_lang::version::INCAN_VERSION.to_owned(),
            mode: CodegraphMode::Strict,
            root_path: self.root.clone(),
            languages: vec![CodegraphLanguage::Rust],
            package: Some(CodegraphPackage {
                name: std::env::var("CARGO_PKG_NAME")
                    .ok()
                    .or_else(|| Some(tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).to_string())),
                version: std::env::var("CARGO_PKG_VERSION").ok(),
                root_path: Some(self.root.clone()),
            }),
            semantic_contexts: Vec::new(),
            degraded: false,
        })];
        let (mut items, bindings) = tracing::trace_span!(
            target: "incan::invocation", "rust_codegraph::checked_declarations",
            krate = %tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE),
        )
        .in_scope(|| crate::rust_facts::checked_local_crate(tcx));
        let digests = tracing::trace_span!(
            target: "incan::invocation", "rust_codegraph::signature_digests", declarations = bindings.len(),
        )
        .in_scope(|| {
            items.seal_signatures().map_err(|error| error.to_string())?;
            graph_signatures(&items, bindings)
        })?;
        let facts = tracing::trace_span!(
            target: "incan::invocation", "rust_codegraph::stage_facts", items = items.items.len(),
        )
        .in_scope(|| {
            Self::stage_facts(
                output,
                &tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).to_string(),
                &items,
            )
        })?;
        drop(items);
        let _graph = tracing::trace_span!(
            target: "incan::invocation", "rust_codegraph::stage_graph",
        )
        .entered();
        // Identities must print identically in a defining crate and a consumer, regardless of reexports or aliases.
        with_resolve_crate_name!(with_no_trimmed_paths!(with_no_visible_paths!({
            crate::rust_graph_records::declarations(tcx, digests, &mut graph);
        })));
        let mut staged = StagedOutput::new(output.to_path_buf())?;
        write_observed_graph(tcx, graph, Path::new(&self.root), staged.file.as_file_mut())
            .map_err(|error| format!("cannot stage Rust codegraph {}: {error}", output.display()))?;
        Ok(StagedObservation { graph: staged, facts })
    }

    /// Write the crate's fact set while its declaration records are alive, then leave only its staged files.
    fn stage_facts(
        output: &Path,
        name: &str,
        items: &incan_frontend::rust_abi_cache::NativeFacts,
    ) -> Result<Vec<StagedOutput>, String> {
        let files = prepare_rust_fact_set(name, items).map_err(|error| error.to_string())?;
        let marker = incan_frontend::rust_abi_cache::graph_fact_set(output);
        let mut staged = Vec::with_capacity(3);
        for (path, bytes) in RustFactSetFiles::paths(&marker).into_iter().zip(files.contents()) {
            let mut file = StagedOutput::new(path)?;
            file.file
                .write_all(bytes)
                .map_err(|error| format!("cannot stage Rust facts {}: {error}", file.destination.display()))?;
            staged.push(file);
        }
        Ok(staged)
    }
}

/// Consume the declaration batch, then encode each body occurrence at its visit, in the original export order.
/// Only declarations need the initial identity map: Rust occurrence IDs use semantic owner paths and HIR ordinals,
/// never physical source paths. File IDs and their links are already mapped by the declaration batch. The encoder
/// consumes each occurrence before the visitor continues and is itself consumed before code generation resumes.
pub(crate) fn write_observed_graph(
    tcx: TyCtxt<'_>,
    declarations: Vec<CodegraphRecord>,
    root: &Path,
    output: &mut impl Write,
) -> Result<(), GraphArtifactError> {
    let mut encoder = GraphEncoder::new(root, graph_identities(&declarations, root)?)?;
    for record in declarations {
        encoder.push(&record)?;
    }
    let mut accepted = Ok(());
    with_resolve_crate_name!(with_no_trimmed_paths!(with_no_visible_paths!({
        crate::rust_graph_bodies::references(tcx, &mut |record| {
            if accepted.is_ok() {
                accepted = encoder.push(&record);
            }
        });
    })));
    accepted?;
    encoder.finish(output)
}

/// Retain the checked signature and the definition path of each declaration available to Incan lookup.
fn graph_signatures(
    facts: &incan_frontend::rust_abi_cache::NativeFacts,
    bindings: std::collections::HashMap<rustc_hir::def_id::DefId, String>,
) -> Result<std::collections::HashMap<rustc_hir::def_id::DefId, GraphSignature>, String> {
    let mut digests = std::collections::HashMap::with_capacity(bindings.len());
    for (def, path) in bindings {
        let record = facts
            .declarations
            .get(&path)
            .ok_or_else(|| format!("missing Rust declaration {path}"))?;
        let item = facts
            .items
            .get(&path)
            .ok_or_else(|| format!("missing Rust item {path}"))?;
        let digest = record
            .signature_digest
            .ok_or_else(|| format!("unsealed Rust declaration {path}"))?;
        let interop_path = (!path.starts_with('\0')).then(|| {
            item.definition_path
                .as_deref()
                .unwrap_or(&item.canonical_path)
                .to_owned()
        });
        digests.insert(
            def,
            GraphSignature {
                digest: hex::encode(digest),
                interop_path,
            },
        );
    }
    Ok(digests)
}

#[cfg(test)]
mod tests {
    use super::{ARCHIVE_MAGIC, StagedOutput, canonicalize_archive};

    /// One `ar` member header: the name field, zero times and owners, and the payload size.
    fn header(name: &str, size: usize) -> Vec<u8> {
        format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 644).into_bytes()
    }

    /// A GNU archive, as rustc writes for Linux: the object's long name sits in the `//` table.
    fn gnu_archive(object: &str, payload: &[u8]) -> Vec<u8> {
        let table = format!("{object}/\n");
        let mut bytes = ARCHIVE_MAGIC.to_vec();
        bytes.extend(header("//", table.len()));
        bytes.extend(table.as_bytes());
        bytes.extend(std::iter::repeat_n(b'\n', table.len() % 2));
        bytes.extend(header("/0", payload.len()));
        bytes.extend(payload);
        bytes.extend(std::iter::repeat_n(b'\n', payload.len() % 2));
        bytes
    }

    /// A BSD archive, as rustc writes for Darwin: the object's long name precedes its data inside the member.
    fn bsd_archive(object: &str, payload: &[u8]) -> Vec<u8> {
        let size = object.len() + payload.len();
        let mut bytes = ARCHIVE_MAGIC.to_vec();
        bytes.extend(header(&format!("#1/{}", object.len()), size));
        bytes.extend(object.as_bytes());
        bytes.extend(payload);
        bytes.extend(std::iter::repeat_n(b'\n', size % 2));
        bytes
    }

    /// Objects whose names differ only in rustc's per-invocation suffix give one archive in both formats, and the
    /// canonical name replaces the suffixed one in place.
    #[test]
    fn invocation_suffixes_canonicalize_in_both_archive_formats() -> Result<(), Box<dyn std::error::Error>> {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("incan-archive-names-{unique}"));
        std::fs::create_dir_all(&directory)?;
        let objects = ["unit-0123.cgu0.1t5b42f.rcgu.o", "unit-0123.cgu0.1ggxlf0.rcgu.o"];
        let formats: [(&str, fn(&str, &[u8]) -> Vec<u8>); 2] = [("gnu", gnu_archive), ("bsd", bsd_archive)];
        for (format, write) in formats {
            let mut archives = Vec::new();
            for (index, object) in objects.iter().enumerate() {
                let path = directory.join(format!("{format}-{index}.rlib"));
                let original = write(object, b"object bytes");
                std::fs::write(&path, &original)?;
                canonicalize_archive(&path)?;
                let canonical = std::fs::read(&path)?;
                if canonical.len() != original.len()
                    || canonical.windows(object.len()).any(|name| name == object.as_bytes())
                {
                    return Err(format!("{format}: `{object}` was not renamed in place").into());
                }
                archives.push(canonical);
            }
            if archives[0] != archives[1] {
                return Err(format!("{format}: the two invocations' archives still differ").into());
            }
        }
        std::fs::remove_dir_all(&directory)?;
        Ok(())
    }

    /// A Windows (COFF) archive, as rustc writes for MSVC targets: two empty linker members named `/`, then the
    /// object's long name in a `//` table ended by NUL and padded to an even size.
    fn coff_archive(object: &str, payload: &[u8]) -> Vec<u8> {
        let mut table = format!("{object}\0").into_bytes();
        table.extend(std::iter::repeat_n(b'\n', table.len() % 2));
        let mut bytes = ARCHIVE_MAGIC.to_vec();
        bytes.extend(header("/", 4));
        bytes.extend([0_u8; 4]);
        bytes.extend(header("/", 8));
        bytes.extend([0_u8; 8]);
        bytes.extend(header("//", table.len()));
        bytes.extend(&table);
        bytes.extend(header("/0", payload.len()));
        bytes.extend(payload);
        bytes.extend(std::iter::repeat_n(b'\n', payload.len() % 2));
        bytes
    }

    /// The suffix canonicalization holds in the Windows form: one archive from both invocations, renamed in place.
    #[test]
    fn invocation_suffixes_canonicalize_in_the_windows_archive_form() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut archives = Vec::new();
        for (index, object) in ["unit-0123.cgu0.1t5b42f.rcgu.o", "unit-0123.cgu0.1ggxlf0.rcgu.o"]
            .iter()
            .enumerate()
        {
            let path = directory.path().join(format!("coff-{index}.rlib"));
            let original = coff_archive(object, b"object bytes");
            std::fs::write(&path, &original)?;
            canonicalize_archive(&path)?;
            let canonical = std::fs::read(&path)?;
            assert_eq!(canonical.len(), original.len());
            assert!(!canonical.windows(object.len()).any(|name| name == object.as_bytes()));
            assert_eq!(
                canonical[..8 + 2 * 60 + 12],
                original[..8 + 2 * 60 + 12],
                "the linker members changed"
            );
            archives.push(canonical);
        }
        assert_eq!(archives[0], archives[1]);
        Ok(())
    }

    /// rustc's own Windows rlib: the object name in the NUL table and in the link metadata takes its canonical name,
    /// every size and offset stays, and the linker members, the crate metadata and the object's bytes are unchanged.
    #[test]
    fn a_windows_rlib_from_rustc_canonicalizes_in_place() -> Result<(), Box<dyn std::error::Error>> {
        const ORIGINAL: &[u8] = include_bytes!("fixtures/windows_rlib/name-table.rlib");
        const OBJECT: &[u8] = b"coff_names.coff_names.7e3357fd3590ffb0-cgu.0.rcgu.o";
        // Member starts in the fixture: the first linker member, `//`, `lib.rmeta`, `lib.rmeta-link`, the object.
        const TABLE: usize = 0xea;
        const METADATA: usize = 0x15a;
        const LINK: usize = 0x908;
        const OBJECT_MEMBER: usize = 0x9e6;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("libcoff_names.rlib");
        std::fs::write(&path, ORIGINAL)?;
        canonicalize_archive(&path)?;
        let canonical = std::fs::read(&path)?;
        assert_eq!(canonical.len(), ORIGINAL.len());
        assert!(!canonical.windows(OBJECT.len()).any(|name| name == OBJECT));
        assert_eq!(canonical[..TABLE], ORIGINAL[..TABLE], "the linker members changed");
        assert_eq!(
            canonical[METADATA..LINK],
            ORIGINAL[METADATA..LINK],
            "the crate metadata changed"
        );
        assert_eq!(
            canonical[OBJECT_MEMBER..],
            ORIGINAL[OBJECT_MEMBER..],
            "the object member changed"
        );
        let name = &canonical[TABLE + 60..TABLE + 60 + OBJECT.len()];
        assert!(name.starts_with(b"incan-") && name.ends_with(b".rcgu.o"));
        assert_eq!(
            canonical[TABLE + 60 + OBJECT.len()],
            0,
            "the name lost its NUL terminator"
        );
        assert!(
            canonical[LINK..OBJECT_MEMBER]
                .windows(name.len())
                .any(|link| link == name)
        );
        let again = canonical.clone();
        canonicalize_archive(&path)?;
        assert_eq!(
            std::fs::read(&path)?,
            again,
            "a second canonicalization changed the archive"
        );
        Ok(())
    }

    /// A graph publication failure identifies the exact output that could not be written.
    #[test]
    fn write_refusal_names_output_path() -> Result<(), Box<dyn std::error::Error>> {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let output = std::env::current_dir()?
            .join(format!("incan-absent-codegraph-parent-{unique}"))
            .join("unit.incngraph");
        match StagedOutput::new(output.clone()) {
            Err(error) if error.contains(output.to_string_lossy().as_ref()) => Ok(()),
            Err(error) => Err(format!("write refusal omitted `{}`: {error}", output.display()).into()),
            Ok(_) => Err(format!("unexpectedly staged graph at `{}`", output.display()).into()),
        }
    }

    /// Dropping an unsuccessful observation leaves no published graph, even after its bytes were encoded.
    #[test]
    fn graph_output_is_private_until_publication() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        let directory = tempfile::tempdir()?;
        let destination = directory.path().join("unit.incngraph");
        let mut abandoned = StagedOutput::new(destination.clone())?;
        abandoned.file.write_all(b"abandoned")?;
        drop(abandoned);
        assert!(!destination.exists());
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        let mut staged = StagedOutput::new(destination.clone())?;
        staged.file.write_all(b"published")?;
        assert!(!destination.exists());
        staged.publish()?;
        assert_eq!(std::fs::read(destination)?, b"published");
        Ok(())
    }
}
