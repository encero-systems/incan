//! Register Incan source files and map one-based plan locations, whose columns count bytes, to rustc spans.

use incan_semantics_core::native_positions::{NativePositionMap, SourceCoordinate};

use crate::error::PlanError;
use crate::plan::SourceSpan;
use rustc_span::source_map::SourceMap;
use rustc_span::{BytePos, DUMMY_SP, FileName, Pos, SourceFile, Span, StableSourceFileId, SyntaxContext};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// The test files of the unit this process compiles that were checked with generated case entries
/// (`crate::test_cases`), by the file name plans give them, each with the text it was checked as. The entries lie past
/// the file's own last line, so their spans resolve only against that text. The registry is this process's alone: a
/// plan compiled in another process takes the texts with it ([`checked_texts`]).
static CHECKED_SOURCES: Mutex<BTreeMap<String, CheckedSource>> = Mutex::new(BTreeMap::new());

/// The text a test file was checked as, and the name rustc gives it: the file's stem and a digest of the text under
/// the temporary directory, so an unchanged text keeps its name and the native unit its reuse. Nothing is written
/// under that name: the text is registered with rustc's source map from memory.
#[derive(Clone)]
struct CheckedSource {
    name: PathBuf,
    text: String,
}
static CAPTURED_SOURCES: Mutex<Option<CapturedSources>> = Mutex::new(None);

#[path = "spans/published.rs"]
mod published;
pub(crate) use published::{deserialize_sources, serialize_sources};

/// One text-free source registration per admitted logical dependency file.
pub(crate) type PublishedSources =
    BTreeMap<String, Arc<incan_semantics_core::executable_representation::PublishedFile>>;

/// How rustc names the Incan text it receives from a checked source capture.
pub(crate) enum CapturedSourceNames {
    /// Preserve ordinary real file names in a native Incan unit.
    Files,
    /// Show Incan source in shared-crate diagnostics while Rust dep-info records only the Rust source reads.
    Diagnostics,
}

/// Checked position maps for each authored source file in a native library.
pub(crate) type NativeDocumentation = BTreeMap<String, NativePositionMap>;

/// Projected debug sources selected from the written Incan definitions before a mixed Rust root expands.
pub(crate) struct MixedDebugSources {
    texts: BTreeMap<String, String>,
    declarations: BTreeMap<String, SourceSpan>,
}

/// Source files and declaration spans issued by the mixed rustc session's source map.
pub(crate) struct RegisteredMixedDebugSources {
    pub(crate) files: BTreeMap<String, StableSourceFileId>,
    pub(crate) declarations: BTreeMap<String, Span>,
}

impl MixedDebugSources {
    /// Take the texts projected while keying native reuse, or project the already checked texts for a cold request.
    pub(crate) fn new(
        mut texts: BTreeMap<String, String>,
        modules: &[incan_frontend::ParsedModule],
        positions: &NativeDocumentation,
        plan: &crate::plan::Plan,
    ) -> Result<Self, String> {
        if texts.is_empty() {
            for module in modules {
                let file = module.file_path.to_string_lossy();
                let Some(position) = positions.get(file.as_ref()) else {
                    continue;
                };
                let mut projected = String::new();
                position.write_projected(&module.source, |fragment| projected.push_str(fragment))?;
                texts.insert(file.into_owned(), projected);
            }
        }
        let declarations = plan
            .functions
            .iter()
            .map(|function| {
                let mut span = function.span.clone();
                let file = span.file.as_str();
                let positions = positions
                    .get(file)
                    .ok_or_else(|| format!("mixed debug declaration has no source projection: {file}"))?;
                let point = positions.native(SourceCoordinate {
                    line: span.line,
                    column: span.column,
                });
                span.line = point.line;
                span.column = point.column;
                Ok((function.name.clone(), span))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { texts, declarations })
    }

    /// Register compiler-owned definitions in their projected Incan file. Custom names keep them out of Rust dep-info.
    pub(crate) fn register(self, map: &SourceMap) -> Result<RegisteredMixedDebugSources, PlanError> {
        let files = self
            .texts
            .into_iter()
            .map(|(file, text)| {
                let real = FileName::Real(
                    map.path_mapping()
                        .to_real_filename(map.working_dir(), rustc_source_name(Path::new(&file)).as_path()),
                );
                let name = FileName::Custom(real.prefer_remapped_unconditionally().to_string());
                (file, map.new_source_file(name, text))
            })
            .collect::<BTreeMap<_, _>>();
        let registered = files
            .iter()
            .map(|(file, source)| (file.clone(), source.stable_id))
            .collect();
        let sources = Sources {
            map,
            documentation: None,
            files: RefCell::new(files),
        };
        let declarations = self
            .declarations
            .into_iter()
            .map(|(name, position)| {
                if !sources.files.borrow().contains_key(position.file.as_str()) {
                    return Err(PlanError::Invalid {
                        function: name,
                        reason: "mixed debug declaration has no registered source".into(),
                    });
                }
                Ok((name, sources.span(&position)?))
            })
            .collect::<Result<_, PlanError>>()?;
        Ok(RegisteredMixedDebugSources {
            files: registered,
            declarations,
        })
    }
}

/// Authored texts and their checked native projection, selected once for each rustc session.
#[derive(Default)]
pub(crate) struct CapturedSourceInput {
    /// Leased directory a detached worker reads in place.
    pub(crate) directory: Option<PathBuf>,
    /// Texts already owned by an in-process compilation.
    pub(crate) texts: BTreeMap<String, String>,
    /// Shared ranges that also travel through the worker's authenticated handoff.
    pub(crate) documentation: Arc<NativeDocumentation>,
    /// Producer indexes for consumer-instantiated generic and lifted frames; no dependency text is retained.
    pub(crate) published: Arc<PublishedSources>,
    /// Immutable coordinate view computed once for this input. Authored source geometry still reads `documentation`
    /// alone; a dependency's index never becomes an authored text input or a position record of this Loaf.
    pub(crate) native_positions: OnceLock<Arc<NativeDocumentation>>,
    /// Projected source files already registered for the mixed crate's written declarations.
    pub(crate) registered: BTreeMap<String, StableSourceFileId>,
}

/// Join span projections without mixing dependency indexes into the owning Loaf's source receipt or publication.
/// Each map is copied once at this boundary, only when dependency frames need the combined view.
pub(crate) fn native_positions(
    authored: &Arc<NativeDocumentation>,
    published: &PublishedSources,
) -> Arc<NativeDocumentation> {
    if published.is_empty() {
        return Arc::clone(authored);
    }
    let mut positions = authored.as_ref().clone();
    positions.extend(
        published
            .iter()
            .map(|(file, source)| (file.clone(), source.positions.clone())),
    );
    Arc::new(positions)
}

impl CapturedSourceInput {
    /// Share the same combined span projection between native digest preparation and rustc's source readers.
    pub(crate) fn positions(&self) -> &Arc<NativeDocumentation> {
        self.native_positions
            .get_or_init(|| native_positions(&self.documentation, &self.published))
    }
}

/// Captured inputs and their registrations in the invocation's single rustc source map.
struct CapturedSources {
    input: CapturedSourceInput,
    registered: BTreeMap<String, StableSourceFileId>,
    authored: HashMap<StableSourceFileId, AuthoredCapture>,
    names: CapturedSourceNames,
}

impl CapturedSources {
    /// Move checked text into rustc on first use. A fresh process reads the leased file at that same boundary.
    /// Separate span translators share the registration, including rustc's byte positions and line table.
    fn load(&mut self, map: &SourceMap, logical: &str, path: &Path) -> Result<Option<Arc<SourceFile>>, String> {
        if let Some(&registration) = self.registered.get(logical) {
            if self
                .input
                .documentation
                .get(logical)
                .is_some_and(|positions| !positions.is_identity())
                && let Some(text) = self.input.texts.remove(logical)
            {
                let name = FileName::Real(
                    map.path_mapping()
                        .to_real_filename(map.working_dir(), rustc_source_name(path).as_path()),
                );
                self.authored.insert(
                    registration,
                    AuthoredCapture {
                        logical: logical.to_owned(),
                        source: Some((name, text)),
                        registered: None,
                    },
                );
            }
            return map
                .source_file_by_stable_id(registration)
                .map(Some)
                .ok_or_else(|| format!("captured source {logical} is missing from this rustc source map"));
        }
        if let Some(index) = self.input.published.get(logical) {
            let source = published::register(map, logical, index)?;
            self.registered.insert(logical.to_owned(), source.stable_id);
            return Ok(Some(source));
        }
        let Some(text) = self.read_text(logical, path)? else {
            return Ok(None);
        };
        let real_name = FileName::Real(
            map.path_mapping()
                .to_real_filename(map.working_dir(), rustc_source_name(path).as_path()),
        );
        let display_name = FileName::Custom(real_name.prefer_remapped_unconditionally().to_string());
        let (name, authored_name) = match self.names {
            CapturedSourceNames::Files => (real_name, display_name),
            CapturedSourceNames::Diagnostics => (display_name, real_name),
        };
        let (text, authored) = match self.input.documentation.get(logical) {
            Some(positions) if !positions.is_identity() => {
                let mut projected = String::new();
                positions.write_projected(&text, |fragment| projected.push_str(fragment))?;
                let authored = AuthoredCapture {
                    logical: logical.to_owned(),
                    source: Some((authored_name, text)),
                    registered: None,
                };
                (projected, Some(authored))
            }
            _ => (text, None),
        };
        let _registration = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::register_captured_source", input = logical, bytes = text.len()).entered();
        let source = map.new_source_file(name, text);
        self.registered.insert(logical.to_owned(), source.stable_id);
        if let Some(authored) = authored {
            self.authored.insert(source.stable_id, authored);
        }
        Ok(Some(source))
    }

    /// Prefer the checked capture. When there is no capture for a planned file requiring projection, read the
    /// same authored path that the source map would have opened to translate its spans.
    fn read_text(&mut self, logical: &str, path: &Path) -> Result<Option<String>, String> {
        if let Some(text) = self.input.texts.remove(logical) {
            return Ok(Some(text));
        }
        if let Some(directory) = &self.input.directory
            && let Some(text) =
                incan_driver::sources::read_captured_source(directory, logical).map_err(|error| error.message)?
        {
            return Ok(Some(text));
        }
        if self.input.documentation.contains_key(logical) {
            return std::fs::read_to_string(path)
                .map(Some)
                .map_err(|error| format!("cannot read native source {}: {error}", path.display()));
        }
        Ok(None)
    }
}

/// Authored bytes move into rustc only if an outward diagnostic needs their text.
struct AuthoredCapture {
    logical: String,
    source: Option<(FileName, String)>,
    registered: Option<StableSourceFileId>,
}

/// Select the logical source path rustc supplied from an Incan library span. The source loader remaps Loaf
/// files into this namespace. Joined Crates also carry rustc's delimiters for custom file names.
pub(crate) fn caller_artifact_path(file: rustc_span::Symbol) -> Option<rustc_span::Symbol> {
    loaf_source_name(file.as_str()).map(|name| rustc_span::Symbol::intern(&name))
}

/// The name `source/loaves/<loaf>/<path>.incn` of a Loaf's source in the spelling rustc gives it, or `None` for any
/// other file. On Windows rustc joins the logical prefix and the file's place below it with `\`
/// (`source/loaves/models\src\keys.incn`), so the name is first spelled with `/`, as every published record has it.
fn loaf_source_name(written: &str) -> Option<String> {
    let path = written
        .strip_prefix('<')
        .and_then(|path| path.strip_suffix('>'))
        .unwrap_or(written);
    let path = incan_loaf_names::portable(Path::new(path));
    let qualified = path.strip_prefix("source/loaves/")?;
    let (loaf, source) = qualified.split_once('/')?;
    if loaf.is_empty() || !source.ends_with(".incn") || source.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    Some(path)
}

/// Translate a rustc span at the diagnostic boundary without changing the span in the compiled unit.
pub(crate) fn authored_span(map: &SourceMap, span: Span) -> Span {
    let project = || {
        if span.is_dummy() {
            return None;
        }
        let mut current = CAPTURED_SOURCES.lock().ok()?;
        let capture = current.as_mut()?;
        if capture.authored.is_empty() {
            return None;
        }
        let lo = map.lookup_char_pos(span.lo());
        let source = capture.authored.get_mut(&lo.file.stable_id)?;
        let hi = map.lookup_char_pos(span.hi());
        if lo.file.stable_id != hi.file.stable_id {
            return None;
        }
        let positions = capture.input.documentation.get(&source.logical)?;
        if let Some((name, text)) = source.source.take() {
            source.registered = Some(map.new_source_file(name, text).stable_id);
        }
        let file = map.source_file_by_stable_id(source.registered?)?;
        let authored_pos = |location: rustc_span::Loc, position: BytePos| {
            let at = positions.authored(byte_coordinate(&location, position)?);
            byte_pos(&file, at)
        };
        Some(Span::new(
            authored_pos(lo, span.lo())?,
            authored_pos(hi, span.hi())?,
            SyntaxContext::root(),
            None,
        ))
    };
    project().unwrap_or(span)
}

/// The one-based line and byte column of `position`, which rustc located as `location`.
fn byte_coordinate(location: &rustc_span::Loc, position: BytePos) -> Option<SourceCoordinate> {
    let file = &location.file;
    let start = file.lines().get(location.line.checked_sub(1)?)?.to_usize();
    let offset = (position - file.start_pos).to_usize().checked_sub(start)?;
    Some(SourceCoordinate {
        line: i64::try_from(location.line).ok()?,
        column: i64::try_from(offset).ok()?.checked_add(1)?,
    })
}

/// Resolve a mapped byte coordinate through rustc's authored line-start index. A column past the line, or inside a
/// character, names no position.
fn byte_pos(file: &SourceFile, at: SourceCoordinate) -> Option<BytePos> {
    let line = usize::try_from(at.line - 1).ok()?;
    let column = usize::try_from(at.column - 1).ok()?;
    let text = file.src.as_ref()?;
    let lines = file.lines();
    let start = lines.get(line)?.to_usize();
    let end = lines.get(line + 1).map_or(text.len(), Pos::to_usize);
    let slice = text.get(start..end)?;
    slice.is_char_boundary(column).then_some(())?;
    Some(file.start_pos + BytePos(u32::try_from(start + column).ok()?))
}

/// Keep the invocation's capture available to rustc query threads only while its source map is active.
pub(crate) struct CapturedSourceScope(Option<CapturedSources>);

impl Drop for CapturedSourceScope {
    /// Restore the previous capture so a subsequent resident invocation cannot see these bytes.
    fn drop(&mut self) {
        if let Ok(mut directory) = CAPTURED_SOURCES.lock() {
            *directory = self.0.take();
        }
    }
}

/// Select the request's captured texts and leased directory for a single native compilation.
pub(crate) fn captured_source_scope(
    mut input: CapturedSourceInput,
    names: CapturedSourceNames,
) -> Result<CapturedSourceScope, String> {
    let mut active = CAPTURED_SOURCES
        .lock()
        .map_err(|_| "captured source registry is poisoned")?;
    let capture = (input.directory.is_some()
        || !input.texts.is_empty()
        || !input.documentation.is_empty()
        || !input.published.is_empty())
    .then_some(CapturedSources {
        registered: std::mem::take(&mut input.registered),
        input,
        authored: HashMap::new(),
        names,
    });
    Ok(CapturedSourceScope(std::mem::replace(&mut *active, capture)))
}

/// Release unused texts after the final native query. Pending native diagnostics keep their authored spans
/// available through the end of the invocation.
pub(crate) fn release_captured_sources() -> Result<(), String> {
    let mut active = CAPTURED_SOURCES
        .lock()
        .map_err(|_| "captured source registry is poisoned")?;
    if let Some(capture) = active.as_mut()
        && !capture.authored.is_empty()
    {
        capture.input.texts.clear();
        capture.registered.clear();
    } else {
        *active = None;
    }
    Ok(())
}

/// Match rustc's root debug scope to its definition file. In a joined crate, the HIR declaration is in the Rust
/// root, so rustc must extend that scope to the Incan file when it sees the MIR statement spans.
pub(crate) fn debug_root_span(body: Span, definition: Span) -> Span {
    let joined = CAPTURED_SOURCES.lock().ok().is_some_and(|capture| {
        capture
            .as_ref()
            .is_some_and(|capture| matches!(capture.names, CapturedSourceNames::Diagnostics))
    });
    if joined && !definition.is_dummy() {
        definition
    } else {
        body
    }
}

/// Record the texts the unit's files were checked as where they differ from the files, replacing the previous unit's
/// records, so a file checked as itself resolves against itself. The records live in this process only, so a test run
/// leaves nothing in the temporary directory.
pub(crate) fn retain_checked_sources(checked: &[(PathBuf, String)]) -> Result<(), String> {
    retain_checked_source_refs(checked.iter().map(|(file, text)| (file, text)))
}

/// Record the same checked texts from a borrow of the test layout's existing overlay index.
pub(crate) fn retain_checked_source_refs<'a>(
    checked: impl IntoIterator<Item = (&'a PathBuf, &'a String)>,
) -> Result<(), String> {
    let mut sources = BTreeMap::new();
    for (file, text) in checked {
        let digest: String = Sha256::digest(text.as_bytes())
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let stem = file.file_stem().and_then(|stem| stem.to_str()).unwrap_or("test");
        let name = incan_driver::invocation_inputs::temporary_root().join(format!("{stem}-{digest}.incn"));
        let source = CheckedSource {
            name,
            text: text.clone(),
        };
        sources.insert(file.to_string_lossy().into_owned(), source);
    }
    *CHECKED_SOURCES
        .lock()
        .map_err(|_| "checked source registry is poisoned".to_string())? = sources;
    Ok(())
}

/// The recorded files with the texts they were checked as, for a plan that another process compiles: that process
/// records them again ([`retain_checked_sources`]), so it depends on neither this process nor its temporary directory.
pub(crate) fn checked_texts() -> Result<Vec<(PathBuf, String)>, String> {
    let sources = CHECKED_SOURCES
        .lock()
        .map_err(|_| "checked source registry is poisoned".to_string())?;
    Ok(sources
        .iter()
        .map(|(file, source)| (PathBuf::from(file), source.text.clone()))
        .collect())
}

/// The text a file was checked as and its name, when it was checked with generated entries.
fn checked_source(file: &str) -> Option<CheckedSource> {
    CHECKED_SOURCES.lock().ok()?.get(file).cloned()
}

/// Source files retained for the invocation; no generated Rust file enters this map.
pub struct Sources<'a> {
    map: &'a SourceMap,
    documentation: Option<Arc<NativeDocumentation>>,
    files: RefCell<BTreeMap<String, Arc<SourceFile>>>,
}

impl<'a> Sources<'a> {
    /// Start a per-invocation source cache; files are loaded only at their first use.
    pub fn new(map: &'a SourceMap) -> Self {
        let documentation = CAPTURED_SOURCES
            .lock()
            .ok()
            .and_then(|capture| capture.as_ref().map(|capture| Arc::clone(capture.input.positions())));
        Self {
            map,
            documentation,
            files: RefCell::new(BTreeMap::new()),
        }
    }

    /// Keep rustc's logical filename and remapping while reading a captured file from its private placement. A test
    /// file checked with generated entries is registered from its checked text under its checked name.
    fn load(&self, file: &str) -> Result<Arc<SourceFile>, PlanError> {
        let failed = |reason: String| PlanError::Invalid {
            function: file.to_owned(),
            reason,
        };
        if let Some(checked) = checked_source(file) {
            let real = self
                .map
                .path_mapping()
                .to_real_filename(self.map.working_dir(), rustc_source_name(&checked.name).as_path());
            return Ok(self.map.new_source_file(FileName::Real(real), checked.text));
        }
        let path = Path::new(file);
        let mut capture = CAPTURED_SOURCES
            .lock()
            .map_err(|_| failed("captured source registry is poisoned".into()))?;
        if let Some(capture) = capture.as_mut()
            && let Some(source) = capture.load(self.map, file, path).map_err(failed)?
        {
            return Ok(source);
        }
        drop(capture);
        let _span = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::load_source_file", input = %path.display()).entered();
        self.map.load_file(path).map_err(|error| failed(error.to_string()))
    }

    /// Map a byte column into its source line's byte offset, refusing a coordinate outside its line or inside a
    /// character: no valid program produces one, so it stays an internal error.
    /// The origin of an empty file is its EOF and maps to a zero-width span in that file.
    /// Published declarations bind to an imported source index without loading text. A canonical package identity
    /// without published position evidence still has no source file and keeps its dummy span.
    /// Lookups borrow the shared filename; only a new cache entry or an owned refusal copies its text.
    pub fn span(&self, location: &SourceSpan) -> Result<Span, PlanError> {
        let file = location.file.as_str();
        if file.starts_with("pub::") {
            return Ok(DUMMY_SP);
        }
        let invalid = || PlanError::Invalid {
            function: file.to_owned(),
            reason: "source coordinate is outside the retained file".into(),
        };
        if !self.files.borrow().contains_key(file) {
            let source = self.load(file)?;
            self.files.borrow_mut().insert(file.to_owned(), source);
        }
        let files = self.files.borrow();
        let source = files.get(file).ok_or_else(invalid)?;
        let authored = SourceCoordinate {
            line: location.line,
            column: location.column,
        };
        let point = self
            .documentation
            .as_ref()
            .and_then(|documentation| documentation.get(file))
            .map_or(authored, |positions| positions.native(authored));
        if source.src.is_none() {
            return published::span(source, point).ok_or_else(invalid);
        }
        let text = source.src.as_ref().ok_or_else(invalid)?;
        let line = usize::try_from(point.line - 1).map_err(|_| invalid())?;
        let column = usize::try_from(point.column - 1).map_err(|_| invalid())?;
        // rustc's line table, computed once per file, locates the line; rescanning the text before it for every
        // span made span construction quadratic in the file's length.
        let starts = source.lines();
        let Some(offset) = starts.get(line).map(Pos::to_usize) else {
            if text.is_empty() && line == 0 && column == 0 {
                let origin = source.start_pos;
                return Ok(Span::new(origin, origin, SyntaxContext::root(), None));
            }
            return Err(invalid());
        };
        let end = starts.get(line + 1).map_or(text.len(), Pos::to_usize);
        let text = text.get(offset..end).ok_or_else(invalid)?;
        let character = text
            .get(column..)
            .and_then(|rest| rest.chars().next())
            .ok_or_else(invalid)?;
        let start = source.start_pos + BytePos(u32::try_from(offset + column).map_err(|_| invalid())?);
        let width = u32::try_from(character.len_utf8()).map_err(|_| invalid())?;
        Ok(Span::new(start, start + BytePos(width), SyntaxContext::root(), None))
    }
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, checked_source, checked_texts, loaf_source_name, retain_checked_sources};

    /// A Loaf's source has one name in both spellings rustc gives it: with the delimiters of a custom file name, and on
    /// Windows with `\` below the logical prefix. Any other file, and a place outside the Loaf, has none.
    #[test]
    fn a_loaf_source_has_one_name() {
        let name = Some("source/loaves/models/src/keys.incn".to_owned());
        assert_eq!(loaf_source_name("source/loaves/models/src/keys.incn"), name);
        assert_eq!(loaf_source_name("<source/loaves/models/src/keys.incn>"), name);
        for file in [
            "source/loaves/models",
            "source/loaves/models/src/keys.rs",
            "source/loaves/models/../keys.incn",
            "source/src/main.incn",
            "/work/source/loaves/models/src/keys.incn",
        ] {
            assert_eq!(loaf_source_name(file), None, "{file}");
        }
        let joined = r"source/loaves/models\src\keys.incn";
        let expected = name.filter(|_| cfg!(windows));
        assert_eq!(loaf_source_name(joined), expected);
        assert_eq!(loaf_source_name(&format!("<{joined}>")), expected);
        assert_eq!(loaf_source_name(r"source/loaves/models\..\keys.incn"), None);
    }

    /// A plan column counts bytes: after characters of two, three and four bytes and a combining mark, behind a
    /// byte-order mark and with CRLF breaks, each column names the character that starts there. A column inside a
    /// character or past the line's break names none, and stays an internal error.
    #[test]
    fn a_plan_column_counts_bytes() {
        use incan_mir_plan_native::SpanFile;
        use rustc_span::FileName;
        use rustc_span::source_map::{FilePathMapping, SourceMap};
        use std::cell::RefCell;
        use std::collections::BTreeMap;

        use super::{Sources, byte_coordinate, byte_pos};
        use crate::plan::SourceSpan;

        rustc_span::create_default_session_globals_then(|| {
            let map = SourceMap::new(FilePathMapping::empty());
            let text = "\u{FEFF}x = 1\r\ny = \"é日😀e\u{301}\" + z\r\n".to_owned();
            let file = map.new_source_file(FileName::Custom("main.incn".into()), text);
            let sources = Sources {
                map: &map,
                documentation: None,
                files: RefCell::new(BTreeMap::from([("main.incn".to_owned(), std::sync::Arc::clone(&file))])),
            };
            let at = |line, column| {
                sources.span(&SourceSpan {
                    file: SpanFile::new("main.incn".to_owned()),
                    line,
                    column,
                })
            };
            for (line, column, expected) in [
                (1, 1, "x"),
                (1, 5, "1"),
                (2, 5, "\""),
                (2, 6, "é"),
                (2, 8, "日"),
                (2, 11, "😀"),
                (2, 15, "e"),
                (2, 16, "\u{301}"),
                (2, 18, "\""),
                (2, 20, "+"),
                (2, 22, "z"),
            ] {
                let span = at(line, column).map_err(|error| format!("{error:?}"));
                let snippet = span.and_then(|span| map.span_to_snippet(span).map_err(|error| format!("{error:?}")));
                assert_eq!(snippet.as_deref(), Ok(expected), "{line}:{column}");
                let span = at(line, column).unwrap_or(rustc_span::DUMMY_SP);
                let location = map.lookup_char_pos(span.lo());
                let coordinate = byte_coordinate(&location, span.lo());
                assert_eq!(coordinate.map(|at| (at.line, at.column)), Some((line, column)));
                assert_eq!(coordinate.and_then(|at| byte_pos(&file, at)), Some(span.lo()));
            }
            for (line, column) in [(2, 7), (2, 9), (2, 12), (2, 17), (2, 24), (3, 2), (0, 1), (2, 0)] {
                assert!(at(line, column).is_err(), "{line}:{column}");
            }
            let inside = super::SourceCoordinate { line: 2, column: 9 };
            assert_eq!(byte_pos(&file, inside), None);
        });
    }

    /// A plan compiled in another process takes its checked texts along: recording them where nothing is recorded
    /// restores the text with the generated entries, under the same name, and nothing is written under that name.
    ///
    /// The name lies in the process's shared temporary directory, where an earlier toolchain wrote these files, so the
    /// text carries this run's own mark: the name is one no earlier run can have written.
    #[test]
    fn checked_texts_restore_the_text_in_a_process_without_a_record() -> Result<(), String> {
        let name = "/nowhere/test_handed_off.incn";
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let text = format!(
            "# run {} {run}\ndef test_one() -> None:\n    pass\n\n\ndef generated_entry() -> None:\n    test_one()\n",
            std::process::id()
        );
        retain_checked_sources(&[(PathBuf::from(name), text.clone())])?;
        let recorded = checked_source(name).ok_or("the checked text was not recorded")?;
        let carried = checked_texts()?;
        retain_checked_sources(&[])?;
        assert!(checked_source(name).is_none());

        retain_checked_sources(&carried)?;
        let restored = checked_source(name).ok_or("the carried text restored no record")?;
        assert_eq!(restored.text, text);
        assert_eq!(restored.name, recorded.name);
        assert!(
            !restored.name.exists(),
            "a checked text was written to {}",
            restored.name.display()
        );
        retain_checked_sources(&[])
    }
}

/// The name a source is registered under in rustc's source map, which `file!()`, panic locations and debug information
/// show: its plain spelling, which on Windows drops the verbatim prefix (`\\?\C:\…`) a resolved path carries, so they
/// show the path a developer types. Elsewhere the path as it is.
fn rustc_source_name(path: &Path) -> PathBuf {
    crate::frontend::source_keys::plain(path).into_owned()
}
