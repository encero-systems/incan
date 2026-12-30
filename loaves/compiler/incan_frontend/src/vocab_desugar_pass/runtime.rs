//! Retain bounded native workers and pure responses through the compilation owner's lifetime.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use incan_platform_clock::PipeCancellation;
use internal_models_native::FileStatus;
use internal_models_native::vocabulary_replies::VocabularyReplyRow;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::VocabDesugarPassError;
use super::surface::{self, Expansion, Output};
use crate::ast;
use crate::library_manifest::VocabDesugarerArtifact;
use crate::loaf_index::{LoafEntry, LoafIndex};

mod cache;
mod cache_identity;
mod publication;

/// Externally tagged serde Result::Ok reply in the native vocabulary protocol.
const RUST_VOCAB_RESULT_OK_SYMBOL: &str = "Ok";
/// Externally tagged serde Result::Err reply in the native vocabulary protocol.
const RUST_VOCAB_RESULT_ERR_SYMBOL: &str = "Err";

/// Every framed invocation, including blocked input and output, shares this deadline.
const INVOCATION_TIMEOUT: Duration = Duration::from_secs(10);
/// Refuse unbounded provider output before JSON allocation or decoding.
const MAX_FRAME_BYTES: u64 = 8 * 1024 * 1024;
/// How long a worker whose output pipe closed may take to become reapable. The pipe closes as the process exits, a
/// moment before its status exists; a worker still running after this bound reports the pipe failure instead.
const EXIT_STATUS_BOUND: Duration = Duration::from_secs(1);

/// One admitted executable identity selected through the consumer's resolved dependency index.
#[derive(Clone)]
struct Provider {
    /// The providing Loaf's published name.
    name: String,
    /// Compiled vocabulary unit identity, independent of its artifact location.
    identity: String,
    /// Public syntax version selected by this worker's native artifact.
    syntax_version: u32,
    /// Verified executable under the providing artifact directory.
    path: PathBuf,
    /// Output position from the published declaration descriptor.
    target: incan_vocab::DesugarTarget,
}

/// A worker executable whose published digest was verified, retained until its file changes.
struct Executable {
    /// Physical executable path under the providing artifact directory.
    path: PathBuf,
    /// The file generation the digest was verified against, observed through the handle whose bytes were hashed: its
    /// volume, file id, size, modification and status-change times on every host, so a replacement that keeps the
    /// size and restores the modification time is still another generation.
    stamp: FileStatus,
}

/// Where a dependency publishes its worker: artifact directory, relative path and expected digest.
type ExecutableKey = (PathBuf, String, String);

impl Executable {
    /// Whether the file at the verified path is still the generation whose digest was verified. A file that cannot be
    /// observed is not.
    fn current(&self) -> bool {
        FileStatus::of_path(&self.path, true).is_ok_and(|status| status == self.stamp)
    }
}

/// One node waiting for its module's batched invocation.
struct Pending {
    /// The provider the parser selected for this node.
    provider: Provider,
    /// The public structured request.
    request: Value,
    /// The source node's enclosing range.
    span: ast::Span,
    /// Request identity including the vocabulary unit.
    digest: String,
}

/// The exact source binding and request selected during collection for one deferred node.
struct PreparedNode {
    dependency: String,
    keyword: String,
    digest: String,
}

/// First authored output position for each keyword and its compound spelling.
type OutputPositions = HashMap<String, HashMap<Vec<String>, incan_vocab::DesugarTarget>>;

/// Why a reply produced no expansion: the provider's own refusal keeps its worker, a malformed reply retires it.
enum ReplyFailure {
    /// A well-formed `Err` reply: the provider refused the node and the protocol is intact.
    Refused(VocabDesugarPassError),
    /// The reply failed structural validation, so the worker's protocol state is no longer trusted.
    Malformed(VocabDesugarPassError),
}

impl ReplyFailure {
    /// The node-local diagnostic either failure reports.
    fn into_error(self) -> VocabDesugarPassError {
        match self {
            Self::Refused(error) | Self::Malformed(error) => error,
        }
    }
}

/// Compilation-owner state; workers and responses are keyed by immutable vocabulary unit identity.
#[derive(Default)]
pub struct NativeDesugarerRuntime {
    /// Live workers owned by this runtime and reaped when it is dropped.
    workers: HashMap<String, Worker>,
    /// Verified worker executables, so a digest is computed once per file generation rather than once per node.
    executables: HashMap<ExecutableKey, Executable>,
    /// Only validated responses and node-local errors are retained in memory.
    responses: HashMap<String, Result<Expansion, VocabDesugarPassError>>,
    /// Module nodes collected by the same traversal that later rewrites them.
    pending: Vec<Pending>,
    /// Deferred requests in traversal order within each expanded source span.
    prepared: HashMap<ast::Span, VecDeque<PreparedNode>>,
    /// Admitted output positions by provider manifest digest.
    output_positions: HashMap<String, OutputPositions>,
    /// Collection visits source nodes without invoking providers or using placeholder output.
    collecting: bool,
    /// Unit identities explicitly admitted by the build's provider policy.
    admitted: Vec<String>,
    /// The consumer's response and build-evidence directory; empty until the owner is configured.
    directory: PathBuf,
    /// Consumer root used to keep evidence module paths repository-scoped.
    project_root: PathBuf,
    /// The consumer root as the file system spells it, when that differs from `project_root`: a module path resolved
    /// through a link or in another case still lies under the root.
    physical_root: Option<PathBuf>,
    /// The host policy whose admission decision this owner records.
    policy: String,
    /// Stable authority labels keyed by the providing Loaf's published name.
    covered_by: HashMap<String, String>,
    /// The current module's request decisions, kept for the module's publication when the module finishes.
    evidence: Vec<VocabularyReplyRow>,
    /// The decisions of each module this runtime desugared, by repository-scoped module, for its unit's publications.
    activation: BTreeMap<String, Vec<VocabularyReplyRow>>,
    /// Every repository-scoped module that a completed collection of this runtime's unit selected.
    collected: BTreeSet<String>,
}

impl std::fmt::Debug for NativeDesugarerRuntime {
    /// Expose retained counts without executable paths, request bodies or compiler-private state.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeDesugarerRuntime")
            .field("workers", &self.workers.len())
            .field("responses", &self.responses.len())
            .finish_non_exhaustive()
    }
}

impl NativeDesugarerRuntime {
    /// Create an empty owner; no process starts before an admitted vocabulary node requests expansion.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the build's explicit admission decision and consumer root for repository-scoped evidence.
    pub fn configure(
        &mut self,
        admitted: Vec<String>,
        project_root: PathBuf,
        policy: String,
        covered_by: impl IntoIterator<Item = (String, String)>,
    ) {
        self.admitted = admitted;
        self.directory = project_root.join("target/incan/vocab-responses");
        self.physical_root = incan_loaf_names::physical(&project_root)
            .ok()
            .filter(|physical| *physical != project_root);
        self.project_root = project_root;
        self.policy = policy;
        self.covered_by = covered_by.into_iter().collect();
    }

    /// Begin collecting a fresh module, leaving unrelated workers and pure responses retained.
    pub(super) fn begin_module(&mut self) {
        self.pending.clear();
        self.prepared.clear();
        self.evidence.clear();
        self.responses.retain(|_, response| response.is_ok());
        self.collecting = true;
    }

    /// The number of collected nodes, used to retain the source subtrees that need the replay.
    pub(super) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Invoke each provider once for the module's uncached nodes, then make validated outputs available to rewriting.
    ///
    /// Returns whether the collection deferred any node, so the rewrite has a second pass to make.
    pub(super) fn finish_module(&mut self, module: &str) -> bool {
        self.collecting = false;
        let pending = std::mem::take(&mut self.pending);
        let deferred = !pending.is_empty();
        let mut batches: HashMap<String, Vec<Pending>> = HashMap::new();
        for item in pending {
            if let Some(response) = self.responses.get(&item.digest) {
                let stored = if response.is_ok() { item.digest.as_str() } else { "" };
                self.record(&item.provider, module, "reused", stored);
                continue;
            }
            if let Some(reply) = self.read_cached(&item) {
                self.record(&item.provider, module, "reused", &item.digest);
                self.responses.insert(item.digest, reply);
                continue;
            }
            batches.entry(item.provider.identity.clone()).or_default().push(item);
        }
        for items in batches.into_values() {
            self.invoke_batch(items, module);
        }
        deferred
    }

    /// Obtain a validated expansion, or defer the node and collect its public request while collecting.
    ///
    /// Returns `Ok(None)` for a deferred node; the caller keeps the node for the rewrite's second pass.
    pub(super) fn desugar_node(
        &mut self,
        loaves: &LoafIndex,
        block: &ast::VocabBlockStmt,
        span: ast::Span,
        module: Option<&str>,
    ) -> Result<Option<Expansion>, VocabDesugarPassError> {
        if !self.collecting {
            return self.replay_node(block, span).map(Some);
        }
        let provider = self.provider(loaves, block)?;
        let failure = |message| native_error(&provider, message);
        if !self.covered_by.contains_key(&provider.name) {
            self.record(&provider, module.unwrap_or(""), "not-trusted", "");
            return Err(VocabDesugarPassError::NotTrusted {
                provider: provider.name,
            });
        }
        if !self.admitted.contains(&provider.identity) {
            self.record(&provider, module.unwrap_or(""), "denied", "");
            return Err(failure(
                "provider policy denied this vocabulary unit; a locked dependency and admission are required".into(),
            ));
        }
        let request = surface::request(block, span, module.unwrap_or(""), provider.syntax_version).map_err(failure)?;
        let digest = request_digest(&provider.identity, &request, span);
        self.prepared.entry(span).or_default().push_back(PreparedNode {
            dependency: block.keyword_binding.dependency_key.clone(),
            keyword: block.keyword.clone(),
            digest: digest.clone(),
        });
        self.pending.push(Pending {
            provider,
            request,
            span,
            digest,
        });
        Ok(None)
    }

    /// Consume the response selected for this binding by the collection pass.
    fn replay_node(
        &mut self,
        block: &ast::VocabBlockStmt,
        span: ast::Span,
    ) -> Result<Expansion, VocabDesugarPassError> {
        let missing = || VocabDesugarPassError::Resolution {
            keyword: block.keyword.clone(),
            message: "module vocabulary request was not prepared".into(),
        };
        let request = self
            .prepared
            .get_mut(&span)
            .and_then(VecDeque::pop_front)
            .ok_or_else(missing)?;
        if request.dependency != block.keyword_binding.dependency_key || request.keyword != block.keyword {
            return Err(missing());
        }
        self.responses.get(&request.digest).cloned().ok_or_else(missing)?
    }

    /// Mirror the module's decisions through Oven's trace destination and keep them, replacing any earlier ones of the
    /// same module, for its unit's publication. A module without vocabulary keeps an empty entry, so its publication
    /// releases what the module referenced before.
    pub(super) fn flush_evidence(&mut self, module: &str) {
        let records = std::mem::take(&mut self.evidence);
        let lines: Vec<String> = records.iter().map(trace_line).collect();
        write_trace(&lines);
        let module = self.scoped_module(module);
        self.activation.insert(module, records);
    }

    /// Run one framed batch under the invocation deadline, preserving a separate diagnostic for every source node.
    ///
    /// A provider's own `Err` reply keeps the worker; a transport or count failure, or any reply that fails
    /// structural validation, retires it.
    fn invoke_batch(&mut self, items: Vec<Pending>, module: &str) {
        let Some(first) = items.first() else {
            return;
        };
        let provider = first.provider.clone();
        let packet = json!({"requests": items.iter().map(|item| &item.request).collect::<Vec<_>>()});
        let replies = self.worker_reply(&provider, packet).and_then(|mut reply| {
            match reply.get_mut("responses").map(Value::take) {
                Some(Value::Array(values)) if values.len() == items.len() => Ok(values),
                _ => Err("malformed response: batch reply count differs from its request".into()),
            }
        });
        let mut replies = replies.map(Vec::into_iter);
        let mut malformed = replies.is_err();
        for item in items {
            let frame = replies.as_mut().ok().and_then(Iterator::next);
            let reply = match &frame {
                Some(frame) => validate_reply(&item.provider, frame, item.span, &item.digest),
                None => {
                    let message = replies
                        .as_ref()
                        .err()
                        .cloned()
                        .unwrap_or_else(|| "malformed response: missing batch item".into());
                    Err(ReplyFailure::Malformed(native_error(&provider, message)))
                }
            };
            malformed |= matches!(reply, Err(ReplyFailure::Malformed(_)));
            let stored = if let (Some(frame), Ok(_)) = (frame, &reply) {
                self.write_cached(&item.digest, frame, item.span);
                item.digest.as_str()
            } else {
                ""
            };
            self.record(&provider, module, "computed", stored);
            self.responses
                .insert(item.digest, reply.map_err(ReplyFailure::into_error));
        }
        if malformed {
            self.workers.remove(&provider.identity);
        }
    }

    /// Retain the native worker through its owner, withdrawing and reaping it after any invocation failure.
    ///
    /// A worker that wrote a frame no request asked for is retired before the request, which a fresh worker serves.
    fn worker_reply(&mut self, provider: &Provider, request: Value) -> Result<Value, String> {
        if self
            .workers
            .get(&provider.identity)
            .is_some_and(Worker::has_unsolicited_frame)
        {
            self.workers.remove(&provider.identity);
            write_trace(&[format!(
                "oven: vocabulary {} unit {}: worker retired after an unsolicited frame",
                provider.name, provider.identity
            )]);
        }
        if !self.workers.contains_key(&provider.identity) {
            self.workers
                .insert(provider.identity.clone(), Worker::start(&provider.path)?);
        }
        let result = self
            .workers
            .get_mut(&provider.identity)
            .ok_or_else(|| "worker owner lost its process".to_string())?
            .invoke(request);
        if result.is_err() {
            self.workers.remove(&provider.identity);
        }
        result
    }

    /// Select the published worker by the parser's dependency identity, refusing old executable formats.
    fn provider(&mut self, loaves: &LoafIndex, block: &ast::VocabBlockStmt) -> Result<Provider, VocabDesugarPassError> {
        let refusal = |message| VocabDesugarPassError::Resolution {
            keyword: block.keyword.clone(),
            message,
        };
        let key = &block.keyword_binding.dependency_key;
        let entry = loaves
            .entry(key)
            .ok_or_else(|| refusal(format!("unknown dependency key `{key}`")))?;
        let vocab = entry
            .artifact
            .manifest
            .vocab
            .as_ref()
            .ok_or_else(|| refusal(format!("dependency `{key}` has no vocab payload")))?;
        let artifact = vocab
            .desugarer_artifact
            .as_ref()
            .ok_or_else(|| refusal(format!("dependency `{key}` has no desugarer artifact")))?;
        let path = self.executable(entry, artifact).map_err(refusal)?.path.clone();
        let digest = &entry.artifact.identity.digest;
        let positions = if let Some(known) = self.output_positions.get(digest) {
            known
        } else {
            let mut positions = OutputPositions::new();
            for surface in &vocab.dsl_surfaces {
                collect_output_positions(&surface.declarations, &mut positions);
            }
            self.output_positions.entry(digest.clone()).or_insert(positions)
        };
        let target = positions
            .get(&block.keyword)
            .and_then(|spellings| spellings.get(block.keyword_binding.compound_tokens.as_slice()))
            .copied()
            .ok_or_else(|| refusal("native desugarer requires a registered output position".into()))?;
        Ok(Provider {
            name: vocab.package_name.clone(),
            identity: artifact.unit_identity.clone(),
            syntax_version: artifact.abi_version,
            path,
            target,
        })
    }

    /// The dependency's verified worker executable, hashed again only when its file generation changes.
    fn executable(&mut self, entry: &LoafEntry, artifact: &VocabDesugarerArtifact) -> Result<&Executable, String> {
        if !matches!(artifact.artifact_kind, incan_vocab::DesugarerArtifactKind::NativeWorker) {
            return Err(
                "WebAssembly vocabulary desugarers are refused; rebuild the Loaf with a native desugarer".into(),
            );
        }
        let cache_key = (
            entry.artifact.dir.clone(),
            artifact.relative_path.clone(),
            artifact.sha256.clone(),
        );
        let current = self.executables.get(&cache_key).is_some_and(Executable::current);
        if !current {
            let verified = verified_executable(&entry.artifact.dir, &artifact.relative_path, &artifact.sha256)?;
            self.executables.insert(cache_key.clone(), verified);
        }
        self.executables
            .get(&cache_key)
            .ok_or_else(|| "verified desugarer executable was not retained".into())
    }

    /// Revalidate cached public output against this request before accepting persistence as evidence of reuse.
    fn read_cached(&self, item: &Pending) -> Option<Result<Expansion, VocabDesugarPassError>> {
        let value = cache::read(&self.directory, item).ok()?;
        validate_reply(&item.provider, &value, item.span, &item.digest)
            .ok()
            .map(Ok)
    }

    /// Atomically retain a validated pure response; optional persistence failure never changes compilation semantics.
    fn write_cached(&self, digest: &str, reply: Value, span: ast::Span) {
        if self.directory.as_os_str().is_empty() {
            return;
        }
        let result = cache::encode(digest, reply, span).and_then(|bytes| {
            let path = cache::path(&self.directory, digest);
            crate::loaf_index::publish_private_record(&path, &bytes, "vocab-response")
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(()) => {
                let _ = fs::remove_file(self.directory.join(format!("{digest}.json")));
            }
            Err(reason) => write_trace(&[format!(
                "vocabulary response cache write failed for {digest}: {reason}; recompute on the next request"
            )]),
        }
    }

    /// Buffer one repository-scoped admission and reuse decision, with the stored reply it references, if any.
    fn record(&mut self, provider: &Provider, module: &str, decision: &str, reply: &str) {
        let row = VocabularyReplyRow {
            unit_kind: String::new(),
            unit_entry: String::new(),
            module: self.scoped_module(module),
            provider: provider.name.clone(),
            unit_identity: provider.identity.clone(),
            policy: self.policy.clone(),
            admitted: !matches!(decision, "denied" | "not-trusted"),
            covered_by: self.covered_by.get(&provider.name).cloned().unwrap_or_default(),
            response: decision.to_owned(),
            reply: reply.to_owned(),
        };
        self.evidence.push(row);
    }

    /// Spell a module path relative to the consumer root, as given or as the file system spells it, or by its file
    /// name when it lies outside that root, with `/` between components on every host.
    fn scoped_module(&self, module: &str) -> String {
        let path = Path::new(module);
        let scoped = std::iter::once(&self.project_root)
            .chain(&self.physical_root)
            .find_map(|root| path.strip_prefix(root).ok());
        incan_loaf_names::portable(scoped.unwrap_or_else(|| Path::new(path.file_name().unwrap_or_default())))
    }
}

/// Whether a failed worker crashed rather than exited with a failure: on Unix it ended by a signal, and on Windows
/// its exit code is an NTSTATUS error, such as an access violation, which Windows reports as the exit code.
fn crashed(status: std::process::ExitStatus) -> bool {
    status
        .code()
        .is_none_or(|code| cfg!(windows) && is_ntstatus_error(code))
}

/// Whether a Windows exit code is an NTSTATUS error: its two high bits are set.
fn is_ntstatus_error(code: i32) -> bool {
    code as u32 & 0xC000_0000 == 0xC000_0000
}

/// Spell one decision as Oven's trace line.
fn trace_line(row: &VocabularyReplyRow) -> String {
    format!(
        "oven: vocabulary {} unit {} module {}: {} (policy {}; admitted {})",
        row.provider, row.unit_identity, row.module, row.response, row.policy, row.admitted
    )
}

/// Mirror lines into the tracing channel's `vocab_runtime` category, or where `OVEN_TRACE` sends Oven's reasoning.
fn write_trace(lines: &[String]) {
    for line in lines {
        crate::trace_flags::emit(crate::trace_flags::Category::VocabRuntime, line);
    }
}

/// Convert a stable request and unit identity to the pure-response reuse key.
fn request_digest(identity: &str, request: &Value, span: ast::Span) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"incan.vocab.response/2\0");
    hasher.update(identity.as_bytes());
    hasher.update(request.to_string().as_bytes());
    if let Some(expansion) = span.expansion {
        hasher.update(expansion);
    }
    hex::encode(hasher.finalize())
}

/// Resolve a published worker under its artifact root, refusing path escapes and a digest mismatch. The file is opened
/// once: its generation is observed through that handle before its bytes are read and hashed, so the stamp names the
/// file whose digest was checked even when the path is replaced meanwhile.
fn verified_executable(root: &Path, relative_path: &str, sha256: &str) -> Result<Executable, String> {
    let relative = Path::new(relative_path);
    if relative.components().any(|part| !matches!(part, Component::Normal(_))) || relative.as_os_str().is_empty() {
        return Err("desugarer artifact path escapes the dependency artifact root".into());
    }
    let root = incan_loaf_names::physical(root)
        .map_err(|error| format!("cannot resolve desugarer artifact root {}: {error}", root.display()))?;
    let selected = root.join(relative);
    let path = incan_loaf_names::physical(&selected)
        .map_err(|error| format!("cannot resolve desugarer artifact {}: {error}", selected.display()))?;
    if !path.starts_with(&root) {
        return Err("desugarer artifact resolves outside the dependency artifact root".into());
    }
    startable_as_verified(&path, cfg!(windows))?;
    let unreadable = |error: std::io::Error| format!("cannot read desugarer artifact {}: {error}", path.display());
    let mut file = fs::File::open(&path).map_err(unreadable)?;
    let stamp = FileStatus::of_file(&file).map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(unreadable)?;
    if hex::encode(Sha256::digest(bytes)) != sha256 {
        return Err("native desugarer artifact checksum mismatch".into());
    }
    Ok(Executable { path, stamp })
}

/// Refuse a worker path that the host would not start as the file whose digest is checked. Where `windows` is set,
/// starting a path without the `.exe` extension starts `<path>.exe` when that file exists, and a `.bat` or `.cmd`
/// path starts a command interpreter, so a worker there must be named `.exe`. Elsewhere a path starts as it is named.
fn startable_as_verified(path: &Path, windows: bool) -> Result<(), String> {
    let executable = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if windows && !executable {
        return Err(format!(
            "native desugarer {} is not named `.exe`; Windows would start another file in its place, so the Loaf must \
             be rebuilt with its worker named `.exe`",
            path.display()
        ));
    }
    Ok(())
}

/// Preserve the declaration roster's authored first match, including nested declaration surfaces.
fn collect_output_positions(declarations: &[incan_vocab::DeclarationSurface], positions: &mut OutputPositions) {
    for declaration in declarations {
        positions
            .entry(declaration.keyword.clone())
            .or_default()
            .entry(declaration.compound_tokens.clone())
            .or_insert(declaration.desugars_to);
        collect_output_positions(&declaration.declarations, positions);
    }
}

/// Decode a response or provider error only after validating every supplied source range.
///
/// Only a well-formed `Err` reply is the provider's refusal; every other failure is a malformed reply.
fn validate_reply(
    provider: &Provider,
    reply: &Value,
    span: ast::Span,
    request_identity: &str,
) -> Result<Expansion, ReplyFailure> {
    let malformed = |message| ReplyFailure::Malformed(native_error(provider, message));
    surface::validate_spans(reply, span).map_err(malformed)?;
    if reply.as_object().is_none_or(|fields| fields.len() != 1) {
        return Err(malformed(
            "malformed response: expected exactly one result variant".into(),
        ));
    }
    if let Some(response) = reply.get(RUST_VOCAB_RESULT_OK_SYMBOL) {
        let expansion =
            surface::response(response, span, request_identity, provider.syntax_version).map_err(malformed)?;
        let position_matches = matches!(
            (&expansion.output, provider.target),
            (Output::Expression(_), incan_vocab::DesugarTarget::Expression)
                | (Output::Statements(_), incan_vocab::DesugarTarget::Statements)
                | (Output::Declarations(_), incan_vocab::DesugarTarget::Declarations)
        );
        return if position_matches {
            Ok(expansion)
        } else {
            Err(malformed(
                "wrong output position for the registered vocabulary declaration".into(),
            ))
        };
    }
    if let Some(error) = reply.get(RUST_VOCAB_RESULT_ERR_SYMBOL) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("malformed provider error".into()))?;
        let reported = error.get("span").and_then(|value| {
            Some(ast::Span::new(
                value.get("start")?.as_u64()?.try_into().ok()?,
                value.get("end")?.as_u64()?.try_into().ok()?,
            ))
        });
        return Err(ReplyFailure::Refused(VocabDesugarPassError::Native {
            provider: provider.name.clone(),
            message: message.into(),
            span: reported,
        }));
    }
    Err(malformed("malformed response: expected one Ok or Err result".into()))
}

/// Construct a provider-named failure, anchored by the caller at the vocabulary node.
fn native_error(provider: &Provider, message: String) -> VocabDesugarPassError {
    VocabDesugarPassError::Native {
        provider: provider.name.clone(),
        message,
        span: None,
    }
}

/// A retained process with independent pipe pumps so blocked writes and reads share one invocation deadline.
///
/// The worker owns its child, the three pumps that move its input, output and error streams, and the channel ends that
/// connect the pumps to the compiler. [`Worker::retire`] releases all of them.
struct Worker {
    /// Child owned and reaped by this worker.
    child: Child,
    /// Executable path retained for process-operation diagnostics.
    executable: PathBuf,
    /// Input pump; only one invocation is outstanding per worker. Retirement closes it.
    input: Option<Sender<Vec<u8>>>,
    /// Framed output or a pipe/protocol failure. Retirement closes it.
    output: Option<Receiver<Result<Value, PipeFailure>>>,
    /// Ends the pumps' pending pipe transfers once the child is reaped, even when a descendant holds a pipe open.
    cancellation: PipeCancellation,
    /// The input, output and error pumps, joined at retirement.
    pumps: Vec<JoinHandle<()>>,
    /// The number the next batch carries; its reply echoes it, so a frame carrying another number, or none, is
    /// unsolicited however soon it arrives.
    next_batch: u64,
}

/// Why a worker's pipes produced no frame.
enum PipeFailure {
    /// A pipe closed or failed, so the worker is exiting: its exit status says why, and the message applies when the
    /// status does not.
    Closed(String),
    /// The worker wrote something that is not a frame; that is the diagnostic, whatever its exit status later is.
    Malformed(String),
}

impl Worker {
    /// Start a host-native worker with no inherited environment, stdin protocol and drained private stderr. Nothing
    /// is passed on, on any host: a desugarer must not depend on the environment, and a reply is keyed by the
    /// vocabulary unit and the request alone.
    fn start(path: &Path) -> Result<Self, String> {
        let mut child = Command::new(path)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start native worker {}: {error}", path.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "worker input pipe is missing".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "worker output pipe is missing".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "worker error pipe is missing".to_string())?;
        let pipe_failure = |error| format!("cannot prepare native worker {} pipes: {error}", path.display());
        let mut cancellation = PipeCancellation::new().map_err(pipe_failure)?;
        let stdin = cancellation.attach(stdin).map_err(pipe_failure)?;
        let stdout = cancellation.attach(stdout).map_err(pipe_failure)?;
        let mut stderr = cancellation.attach(stderr).map_err(pipe_failure)?;
        let (input, pending) = mpsc::channel();
        let (completed, output) = mpsc::sync_channel(1);
        let write_failure = completed.clone();
        let pumps = vec![
            std::thread::spawn(move || pump_input(stdin, pending, write_failure)),
            std::thread::spawn(move || pump_output(stdout, completed)),
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            }),
        ];
        Ok(Self {
            child,
            executable: path.to_path_buf(),
            input: Some(input),
            output: Some(output),
            cancellation,
            pumps,
            next_batch: 0,
        })
    }

    /// Release everything the worker owns: close its channel ends, stop and reap its child, cancel the pumps' pending
    /// pipe transfers and join every pump.
    fn retire(&mut self) {
        drop(self.input.take());
        drop(self.output.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.cancellation.cancel();
        for pump in self.pumps.drain(..) {
            let _ = pump.join();
        }
    }

    /// Whether a frame or pipe failure arrived while no request was outstanding.
    fn has_unsolicited_frame(&self) -> bool {
        self.output
            .as_ref()
            .is_none_or(|output| !matches!(output.try_recv(), Err(TryRecvError::Empty)))
    }

    /// Exchange one module batch within ten seconds, distinguishing signal crashes, exits and malformed frames.
    ///
    /// The batch carries its number and its reply must echo it, so a frame the worker wrote for no request is refused
    /// rather than read as this batch's reply.
    fn invoke(&mut self, mut request: Value) -> Result<Value, String> {
        let batch = self.next_batch;
        self.next_batch += 1;
        if let Value::Object(fields) = &mut request {
            fields.insert("batch".into(), Value::from(batch));
        }
        let mut bytes = serde_json::to_vec(&request)
            .map_err(|error| format!("cannot encode vocab desugar request batch {batch}: {error}"))?;
        bytes.push(b'\n');
        let exited = || "native worker exited before reading its request".to_string();
        self.input
            .as_ref()
            .ok_or_else(exited)?
            .send(bytes)
            .map_err(|_| exited())?;
        let output = self
            .output
            .as_ref()
            .ok_or("native desugarer exited without a response")?;
        match output.recv_timeout(INVOCATION_TIMEOUT) {
            Ok(Ok(value)) if value.get("batch").and_then(Value::as_u64) == Some(batch) => Ok(value),
            Ok(Ok(_)) => Err("unsolicited frame before its reply".into()),
            Ok(Err(PipeFailure::Malformed(message))) => Err(message),
            Ok(Err(PipeFailure::Closed(message))) => match self.exit_status_after_pipe_failure()? {
                Some(status) if !status.success() => Err(if crashed(status) {
                    format!("native desugarer crashed ({status})")
                } else {
                    format!("native desugarer exited with failure ({status})")
                }),
                _ => Err(message),
            },
            Err(RecvTimeoutError::Timeout) => Err("native desugarer exceeded its 10 s invocation time bound".into()),
            Err(RecvTimeoutError::Disconnected) => Err("native desugarer exited without a response".into()),
        }
    }

    /// The worker's exit status after one of its pipes closed, waiting up to [`EXIT_STATUS_BOUND`] for a process that
    /// is still exiting, so a crash is attributed by its signal however late the status becomes available under load.
    fn exit_status_after_pipe_failure(&mut self) -> Result<Option<ExitStatus>, String> {
        let deadline = Instant::now() + EXIT_STATUS_BOUND;
        loop {
            if let Some(status) = self
                .child
                .try_wait()
                .map_err(|error| format!("cannot inspect native worker {}: {error}", self.executable.display()))?
            {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Worker {
    /// Retire the worker, including after a deadline or malformed response, so its process and pumps end with it.
    fn drop(&mut self) {
        self.retire();
    }
}

/// Write queued frames outside the deadline-owning thread so a worker that ignores stdin cannot block the compiler.
fn pump_input(mut pipe: impl Write, pending: Receiver<Vec<u8>>, completed: SyncSender<Result<Value, PipeFailure>>) {
    for bytes in pending {
        if let Err(error) = pipe.write_all(&bytes).and_then(|_| pipe.flush()) {
            let _ = completed.send(Err(PipeFailure::Closed(format!("native worker input failed: {error}"))));
            break;
        }
    }
}

/// Read bounded newline-delimited response frames; stdout is exclusively the worker protocol.
fn pump_output(pipe: impl Read, completed: SyncSender<Result<Value, PipeFailure>>) {
    let mut reader = BufReader::new(pipe);
    loop {
        let mut bytes = Vec::new();
        let result = Read::take(&mut reader, MAX_FRAME_BYTES + 1).read_until(b'\n', &mut bytes);
        let frame = match result {
            Ok(0) => Err(PipeFailure::Closed("native desugarer exited without a response".into())),
            Ok(count) if u64::try_from(count).unwrap_or(u64::MAX) > MAX_FRAME_BYTES => {
                Err(PipeFailure::Malformed("malformed response: frame exceeds 8 MiB".into()))
            }
            Ok(_) => serde_json::from_slice(&bytes)
                .map_err(|error| PipeFailure::Malformed(format!("malformed response: {error}"))),
            Err(error) => Err(PipeFailure::Closed(format!("native worker output failed: {error}"))),
        };
        let failed = frame.is_err();
        if completed.send(frame).is_err() || failed {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{NativeDesugarerRuntime, Output, Pending, PreparedNode, Provider, ast, is_ntstatus_error, json};
    use crate::loaf_index::LoafIndex;
    use incan_vocab::{DesugarTarget, KeywordPlacement, KeywordSurfaceKind, LEGACY_VOCAB_SYNTAX_VERSION};

    /// A Windows worker that faults reports an NTSTATUS error as its exit code; an ordinary failing exit code does not
    /// read as a crash.
    #[test]
    fn a_windows_ntstatus_error_reads_as_a_crash() {
        for crash in [0xC000_0005_u32, 0xC000_00FD, 0xC000_0409, 0xC000_013A] {
            assert!(is_ntstatus_error(crash as i32), "{crash:#x}");
        }
        for exit in [1_u32, 2, 101, 255, 0x7FFF_FFFF, 0x8000_0005] {
            assert!(!is_ntstatus_error(exit as i32), "{exit:#x}");
        }
    }

    /// A module resolved through a linked consumer root, which the file system spells by the link's target, is still
    /// scoped to the root rather than reduced to its file name.
    #[test]
    fn a_module_under_the_physical_consumer_root_is_scoped_to_it() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        std::fs::create_dir_all(project.join("src"))?;
        let linked = root.path().join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&project, &linked)?;
        // A junction, unlike a symbolic link, needs no privilege.
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([&linked, &project])
                .output()?;
            assert!(made.status.success(), "{made:?}");
        }
        let mut runtime = NativeDesugarerRuntime::new();
        runtime.configure(Vec::new(), linked.clone(), String::new(), []);
        let module = incan_loaf_names::physical(&project)?.join("src").join("main.incn");
        assert_eq!(runtime.scoped_module(&module.to_string_lossy()), "src/main.incn");
        assert_eq!(
            runtime.scoped_module(&linked.join("src/main.incn").to_string_lossy()),
            "src/main.incn"
        );
        Ok(())
    }

    /// A replay consumes the admitted requests in their collection order, even when two nodes share a source span.
    #[test]
    fn replay_uses_the_prepared_node_and_its_validated_cached_reply() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let mut runtime = NativeDesugarerRuntime::new();
        runtime.directory = root.path().to_owned();
        super::cache::tests::check_contract(root.path())?;
        runtime.begin_module();
        let span = ast::Span::new(1, 8);
        let provider = Provider {
            name: "fixture".into(),
            identity: "fixture-unit".into(),
            syntax_version: LEGACY_VOCAB_SYNTAX_VERSION,
            path: root.path().join("unused-worker"),
            target: DesugarTarget::Expression,
        };
        let block = ast::VocabBlockStmt {
            keyword: "query".into(),
            keyword_binding: ast::VocabKeywordBinding {
                dependency_key: "fixture".into(),
                activation_namespace: "fixture.dsl".into(),
                is_declaration_owned_clause: false,
                surface_kind: KeywordSurfaceKind::BlockDeclaration,
                compound_tokens: Vec::new(),
                placement: KeywordPlacement::TopLevel,
                clause_body_kind: None,
            },
            decorators: Vec::new(),
            signature_head: None,
            header_args: Vec::new(),
            body: Vec::new(),
            body_item_trailing_commas: Vec::new(),
            not_checked: false,
        };
        for (digest, answer) in [("first", 7), ("second", 9)] {
            let earlier = runtime.directory.join(format!("{digest}.json"));
            fs::write(
                &earlier,
                br#"{"Ok":{"schema_version":3,"output":{"Expression":{"kind":{"Int":99}}}}}"#,
            )?;
            let legacy = Pending {
                provider: provider.clone(),
                request: json!({}),
                span,
                digest: digest.into(),
            };
            assert!(
                runtime.read_cached(&legacy).is_none(),
                "earlier JSON responses count as absent"
            );
            runtime.write_cached(
                digest,
                json!({
                    (incan_lang::lang::surface::constructors::as_str(
                        incan_lang::lang::surface::constructors::ConstructorId::Ok
                    )): {
                        "schema_version": LEGACY_VOCAB_SYNTAX_VERSION,
                        "output": { "Expression": { "kind": { "Int": answer } } }
                    }
                }),
                span,
            );
            assert!(super::cache::path(&runtime.directory, digest).is_file());
            assert!(
                !earlier.exists(),
                "a successful current publication releases the prior form"
            );
            runtime.pending.push(Pending {
                provider: provider.clone(),
                request: json!({}),
                span,
                digest: digest.into(),
            });
            runtime.prepared.entry(span).or_default().push_back(PreparedNode {
                dependency: block.keyword_binding.dependency_key.clone(),
                keyword: block.keyword.clone(),
                digest: digest.into(),
            });
        }
        assert!(runtime.finish_module("main.incn"));
        for expected in ["7", "9"] {
            let expansion = runtime
                .desugar_node(&LoafIndex::default(), &block, span, None)?
                .ok_or("prepared cached node produced no expansion")?;
            let Output::Expression(expression) = expansion.output else {
                return Err("prepared response lost its expression position".into());
            };
            assert!(matches!(expression.node, ast::Expr::Literal(ast::Literal::Int(value)) if value.repr == expected));
        }
        assert!(runtime.desugar_node(&LoafIndex::default(), &block, span, None).is_err());
        Ok(())
    }

    /// A verified worker stays verified only while its file is the generation whose bytes were hashed: rewriting it in
    /// place with bytes of the same length and restoring its modification time makes it another generation, and its
    /// digest is checked again.
    #[test]
    fn a_rewritten_worker_with_its_old_size_and_time_is_verified_again() -> Result<(), Box<dyn std::error::Error>> {
        use sha2::{Digest, Sha256};

        let root = tempfile::tempdir()?;
        // Windows starts a worker only by an `.exe` name, which every other host takes too.
        let worker = root.path().join("worker.exe");
        std::fs::write(&worker, b"first worker")?;
        let modified = std::fs::metadata(&worker)?.modified()?;
        let digest = hex::encode(Sha256::digest(b"first worker"));
        let verified = super::verified_executable(root.path(), "worker.exe", &digest)?;
        assert!(verified.current());
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&worker, b"other worker")?;
        std::fs::File::options()
            .write(true)
            .open(&worker)?
            .set_modified(modified)?;
        assert_eq!(std::fs::metadata(&worker)?.len(), "first worker".len() as u64);
        assert_eq!(std::fs::metadata(&worker)?.modified()?, modified);
        assert!(!verified.current(), "the rewritten worker kept its verified stamp");
        let refused = super::verified_executable(root.path(), "worker.exe", &digest).err();
        assert_eq!(refused.as_deref(), Some("native desugarer artifact checksum mismatch"));
        Ok(())
    }

    /// On Windows a worker starts only by an `.exe` name, which no sibling can take over; elsewhere by any name.
    #[test]
    fn a_windows_worker_must_be_named_exe() {
        use std::path::Path;

        for name in ["worker.exe", "Worker.EXE", r"C:\Loaf\worker.exe"] {
            assert!(super::startable_as_verified(Path::new(name), true).is_ok(), "{name}");
        }
        for name in ["worker", "worker.bat", "worker.cmd", "worker.com", "worker.exe.txt"] {
            let refused = super::startable_as_verified(Path::new(name), true).err();
            assert!(
                refused.is_some_and(|message| message.contains("is not named `.exe`")),
                "{name}"
            );
            assert!(super::startable_as_verified(Path::new(name), false).is_ok(), "{name}");
        }
    }

    /// Retiring a worker whose descendant still holds its three pipes closes the channels, reaps the child, cancels the
    /// pumps' pending transfers and joins every pump, without waiting for the descendant.
    #[cfg(unix)]
    #[test]
    fn retirement_joins_every_pump() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let root = tempfile::tempdir()?;
        let executable = root.path().join("worker");
        let descendant = root.path().join("descendant");
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\n/bin/sleep 6 0<&0 &\necho $! > '{}'\nexec /bin/sleep 30\n",
                descendant.display()
            ),
        )?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
        let mut worker = super::Worker::start(&executable)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(&descendant).map_or(true, |pid| !pid.ends_with('\n')) {
            assert!(Instant::now() < deadline, "the worker's descendant did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        // A request larger than the pipe's buffer leaves the input pump waiting in its write.
        worker
            .input
            .as_ref()
            .ok_or("the worker has no input")?
            .send(vec![b' '; 1 << 20])?;
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(worker.pumps.len(), 3);
        assert!(
            worker.pumps.iter().all(|pump| !pump.is_finished()),
            "every pump waits on a held pipe"
        );
        let started = Instant::now();
        worker.retire();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(worker.input.is_none() && worker.output.is_none() && worker.pumps.is_empty());
        Ok(())
    }

    /// A worker starts with an empty environment: none of the compiler's own variables reaches it. The shell that
    /// runs this probe sets a few names of its own, which are the only names its dump may hold.
    #[cfg(unix)]
    #[test]
    fn a_worker_starts_with_an_empty_environment() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        // The compiler's process holds a variable of its own, so an empty dump is the worker's empty start.
        assert!(
            std::env::var_os("PATH").is_some(),
            "precondition: the probe needs a variable of its own to withhold"
        );
        let root = tempfile::tempdir()?;
        let executable = root.path().join("worker");
        let dump = root.path().join("environment");
        let written = root.path().join("written");
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\n/usr/bin/env > '{}'\n: > '{}'\nexec /bin/sleep 30\n",
                dump.display(),
                written.display()
            ),
        )?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
        let mut worker = super::Worker::start(&executable)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !written.exists() {
            assert!(Instant::now() < deadline, "the worker did not write its environment");
            std::thread::sleep(Duration::from_millis(10));
        }
        worker.retire();
        let shell_own = ["PWD", "OLDPWD", "SHLVL", "_"];
        let reached: Vec<String> = std::fs::read_to_string(&dump)?
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_owned()))
            .filter(|name| !shell_own.contains(&name.as_str()))
            .collect();
        assert!(reached.is_empty(), "the worker received {reached:?}");
        Ok(())
    }
}
