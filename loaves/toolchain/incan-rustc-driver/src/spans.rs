//! Register Incan source files and map one-based scalar plan locations to rustc spans.

use crate::error::PlanError;
use crate::plan::SourceSpan;
use rustc_span::source_map::SourceMap;
use rustc_span::{BytePos, DUMMY_SP, FileName, Pos, SourceFile, Span, StableSourceFileId, SyntaxContext};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The test files of the unit this process compiles that were checked with generated case entries
/// (`crate::test_cases`), by the file name plans give them, each with a written copy of the text it was checked as.
/// The entries lie past the file's own last line, so their spans resolve only against that copy. The registry is this
/// process's alone: a plan compiled in another process takes the texts with it ([`checked_texts`]).
static CHECKED_SOURCES: Mutex<BTreeMap<String, PathBuf>> = Mutex::new(BTreeMap::new());
static CAPTURED_SOURCES: Mutex<Option<CapturedSources>> = Mutex::new(None);

/// How rustc names the Incan text it receives from a checked source capture.
pub(crate) enum CapturedSourceNames {
    /// Preserve ordinary real file names in a native Incan unit.
    Files,
    /// Show Incan source in shared-crate diagnostics while Rust dep-info records only the Rust source reads.
    Diagnostics,
}

/// Ordered authored docstring ranges for files whose native source map can omit their contents.
pub(crate) type NativeDocumentation = BTreeMap<String, Vec<Range<usize>>>;

/// Authored texts and their checked native projection, selected once for each rustc session.
#[derive(Default)]
pub(crate) struct CapturedSourceInput {
    /// Leased directory a detached worker reads in place.
    pub(crate) directory: Option<PathBuf>,
    /// Texts already owned by an in-process compilation.
    pub(crate) texts: BTreeMap<String, String>,
    /// Shared ranges that also travel through the worker's authenticated handoff.
    pub(crate) documentation: Arc<NativeDocumentation>,
}

/// Captured inputs and their registrations in the invocation's single rustc source map.
struct CapturedSources {
    input: CapturedSourceInput,
    registered: BTreeMap<String, StableSourceFileId>,
    names: CapturedSourceNames,
}

impl CapturedSources {
    /// Move checked text into rustc on first use. A fresh process reads the leased file at that same boundary.
    /// Separate span translators share the registration, including rustc's byte positions and line table.
    fn load(&mut self, map: &SourceMap, logical: &str, path: &Path) -> Result<Option<Arc<SourceFile>>, String> {
        if let Some(&registration) = self.registered.get(logical) {
            return map
                .source_file_by_stable_id(registration)
                .map(Some)
                .ok_or_else(|| format!("captured source {logical} is missing from this rustc source map"));
        }
        let Some(mut text) = self.read_text(logical, path)? else {
            return Ok(None);
        };
        if let Some(spans) = self.input.documentation.get(logical) {
            text = native_source(text, spans);
        }
        let name = FileName::Real(map.path_mapping().to_real_filename(map.working_dir(), path));
        let name = match self.names {
            CapturedSourceNames::Files => name,
            CapturedSourceNames::Diagnostics => FileName::Custom(name.prefer_remapped_unconditionally().to_string()),
        };
        let _registration = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::register_captured_source", input = logical, bytes = text.len()).entered();
        let source = map.new_source_file(name, text);
        self.registered.insert(logical.to_owned(), source.stable_id);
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

/// Mask prose without moving the native plan's source coordinates, including positions inside a docstring.
/// The lowered plan still carries documentation values that a signature query materialized.
fn native_source(source: String, documentation: &[Range<usize>]) -> String {
    let mut previous = 0;
    let mut positioned = String::with_capacity(source.len());
    for span in documentation {
        let Some(text) = source.get(span.clone()) else {
            continue;
        };
        if span.start < previous || !text.starts_with(['"', '\'']) {
            continue;
        }
        positioned.push_str(&source[previous..span.start]);
        positioned.extend(text.chars().map(|character| match character {
            '\t' | '\r' | '\n' => character,
            _ => match character.len_utf8() {
                1 => ' ',
                2 => '\u{00a0}',
                3 => '\u{2000}',
                _ => '\u{10000}',
            },
        }));
        previous = span.end;
    }
    if previous == 0 {
        return source;
    }
    positioned.push_str(&source[previous..]);
    positioned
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
    input: CapturedSourceInput,
    names: CapturedSourceNames,
) -> Result<CapturedSourceScope, String> {
    let mut active = CAPTURED_SOURCES
        .lock()
        .map_err(|_| "captured source registry is poisoned")?;
    let capture = (input.directory.is_some() || !input.texts.is_empty() || !input.documentation.is_empty()).then_some(
        CapturedSources {
            input,
            registered: BTreeMap::new(),
            names,
        },
    );
    Ok(CapturedSourceScope(std::mem::replace(&mut *active, capture)))
}

/// Release unused texts and source-map registrations after the final native query, under the compilation lease.
pub(crate) fn release_captured_sources() -> Result<(), String> {
    let capture = CAPTURED_SOURCES
        .lock()
        .map_err(|_| "captured source registry is poisoned")?
        .take();
    drop(capture);
    Ok(())
}

/// Record the texts the unit's files were checked as where they differ from the files, replacing the previous unit's
/// records, so a file checked as itself resolves against itself. Each copy lives in the temporary directory under its
/// file's stem and a digest of its text, so an unchanged text reuses its copy.
pub(crate) fn retain_checked_sources(checked: &[(PathBuf, String)]) -> Result<(), String> {
    let mut copies = BTreeMap::new();
    for (file, text) in checked {
        let digest: String = Sha256::digest(text.as_bytes())
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let stem = file.file_stem().and_then(|stem| stem.to_str()).unwrap_or("test");
        let copy = incan_driver::invocation_inputs::temporary_root().join(format!("{stem}-{digest}.incn"));
        if std::fs::read_to_string(&copy).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&copy, text)
                .map_err(|error| format!("cannot write checked test source {}: {error}", copy.display()))?;
        }
        copies.insert(file.to_string_lossy().into_owned(), copy);
    }
    *CHECKED_SOURCES
        .lock()
        .map_err(|_| "checked source registry is poisoned".to_string())? = copies;
    Ok(())
}

/// The recorded files with the texts they were checked as, for a plan that another process compiles: that process
/// records them again ([`retain_checked_sources`]), so it depends on neither this process nor its temporary directory.
pub(crate) fn checked_texts() -> Result<Vec<(PathBuf, String)>, String> {
    let copies = CHECKED_SOURCES
        .lock()
        .map_err(|_| "checked source registry is poisoned".to_string())?
        .clone();
    copies
        .into_iter()
        .map(|(file, copy)| {
            let text = std::fs::read_to_string(&copy)
                .map_err(|error| format!("cannot read checked test source {}: {error}", copy.display()))?;
            Ok((PathBuf::from(file), text))
        })
        .collect()
}

/// The written copy a file was checked as, when it was checked with generated entries.
fn checked_copy(file: &str) -> Option<PathBuf> {
    CHECKED_SOURCES.lock().ok()?.get(file).cloned()
}

/// Source files retained for the invocation; no generated Rust file enters this map.
pub struct Sources<'a> {
    map: &'a SourceMap,
    files: RefCell<BTreeMap<String, Arc<SourceFile>>>,
}

impl<'a> Sources<'a> {
    /// Start a per-invocation source cache; files are loaded only at their first use.
    pub fn new(map: &'a SourceMap) -> Self {
        Self {
            map,
            files: RefCell::new(BTreeMap::new()),
        }
    }

    /// Keep rustc's logical filename and remapping while reading a captured file from its private placement.
    fn load(&self, file: &str) -> Result<Arc<SourceFile>, PlanError> {
        let failed = |reason: String| PlanError::Invalid {
            function: file.to_owned(),
            reason,
        };
        let checked = checked_copy(file);
        let path = checked.as_deref().unwrap_or_else(|| Path::new(file));
        if checked.is_none() {
            let mut capture = CAPTURED_SOURCES
                .lock()
                .map_err(|_| failed("captured source registry is poisoned".into()))?;
            if let Some(capture) = capture.as_mut()
                && let Some(source) = capture.load(self.map, file, path).map_err(failed)?
            {
                return Ok(source);
            }
        }
        let _span = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::load_source_file", input = %path.display()).entered();
        self.map.load_file(path).map_err(|error| failed(error.to_string()))
    }

    /// Map a character column into its source line's byte offset, refusing out-of-range coordinates.
    /// The origin of an empty file is its EOF and maps to a zero-width span in that file.
    /// Published package identities have no source file; preserve that absence with a dummy span instead of loading
    /// a canonical identity as a path or attributing the declaration to the consumer.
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
        let text = source.src.as_ref().ok_or_else(invalid)?;
        let line = usize::try_from(location.line - 1).map_err(|_| invalid())?;
        let column = usize::try_from(location.column - 1).map_err(|_| invalid())?;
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
        let (within, character) = text.char_indices().nth(column).ok_or_else(invalid)?;
        let start = source.start_pos + BytePos(u32::try_from(offset + within).map_err(|_| invalid())?);
        let width = u32::try_from(character.len_utf8()).map_err(|_| invalid())?;
        Ok(Span::new(start, start + BytePos(width), SyntaxContext::root(), None))
    }
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, checked_copy, checked_texts, native_source, retain_checked_sources};

    /// Generated metadata can still refer to positions in leading or multiline documentation.
    #[test]
    fn native_documentation_mask_keeps_original_source_coordinates() {
        let document = "\"Résumé\n文𐀀\"";
        let code = "\nvalue = 1\n";
        let source = format!("{document}{code}");
        let length = source.len();
        let coordinates: Vec<_> = source.char_indices().map(|(index, _)| index).collect();
        let span = 0..document.len();
        let positioned = native_source(source, std::slice::from_ref(&span));
        assert!(positioned.ends_with(code));
        assert_eq!(positioned.len(), length);
        assert_eq!(
            positioned.char_indices().map(|(index, _)| index).collect::<Vec<_>>(),
            coordinates
        );
        assert!(!positioned.contains("Résumé"));
    }

    /// A plan compiled in another process takes its checked texts along: recording them where nothing is recorded
    /// restores a copy with the generated entries.
    #[test]
    fn checked_texts_restore_the_copy_in_a_process_without_a_record() -> Result<(), String> {
        let name = "/nowhere/test_handed_off.incn";
        let text = "def test_one() -> None:\n    pass\n\n\ndef generated_entry() -> None:\n    test_one()\n";
        retain_checked_sources(&[(PathBuf::from(name), text.to_string())])?;
        let carried = checked_texts()?;
        retain_checked_sources(&[])?;
        assert!(checked_copy(name).is_none());

        retain_checked_sources(&carried)?;
        let copy = checked_copy(name).ok_or("the carried text restored no copy")?;
        let restored =
            std::fs::read_to_string(&copy).map_err(|error| format!("cannot read {}: {error}", copy.display()))?;
        assert_eq!(restored, text);
        retain_checked_sources(&[])
    }
}
