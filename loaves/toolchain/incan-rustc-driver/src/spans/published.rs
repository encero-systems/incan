//! Register admitted dependency coordinates as imported rustc files, without reading or fabricating source text.

use std::sync::Arc;

use incan_semantics_core::executable_representation::PublishedFile;
use incan_semantics_core::native_positions::SourceCoordinate;
use rustc_data_structures::sync::FreezeLock;
use rustc_span::def_id::{LOCAL_CRATE, StableCrateId};
use rustc_span::source_map::SourceMap;
use rustc_span::{
    BytePos, FileName, MultiByteChar, Pos, RelativeBytePos, SourceFile, SourceFileHash, SourceFileHashAlgorithm,
    SourceFileLines, Span, StableSourceFileId, Symbol, SyntaxContext,
};

/// Serialize each file's coordinate payload once in a native worker packet, without Serde's optional Arc support.
pub(crate) fn serialize_sources<S: serde::Serializer>(
    sources: &super::PublishedSources,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(sources.iter().map(|(file, source)| (file, source.as_ref())))
}

/// Restore the typed packet's file indexes and share them with the worker's frame registrations.
pub(crate) fn deserialize_sources<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<super::PublishedSources, D::Error> {
    use serde::Deserialize;
    std::collections::BTreeMap::<String, PublishedFile>::deserialize(deserializer).map(|sources| {
        sources
            .into_iter()
            .map(|(file, source)| (file, Arc::new(source)))
            .collect()
    })
}

/// Register a file once through the invocation's captured-source registry. Its hash identifies coordinate evidence,
/// not unavailable text: Blake3 deliberately emits no DWARF source checksum. The custom name prevents a source read.
pub(super) fn register(map: &SourceMap, logical: &str, index: &PublishedFile) -> Result<Arc<SourceFile>, String> {
    let name = FileName::Custom(logical.to_owned());
    let crate_id = StableCrateId::new(Symbol::intern("incan_published_sources"), false, Vec::new(), "");
    let stable = StableSourceFileId::from_filename_for_export(&name, crate_id);
    let size = u32::try_from(index.native_end).map_err(|_| "published source exceeds rustc's byte range")?;
    let lines = index
        .native_starts
        .iter()
        .map(|offset| {
            u32::try_from(*offset)
                .map(RelativeBytePos::from_u32)
                .map_err(|_| "published line exceeds rustc's byte range")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let characters = index
        .characters
        .iter()
        .map(|character| {
            Ok(MultiByteChar {
                pos: RelativeBytePos::from_u32(
                    u32::try_from(character.offset).map_err(|_| "published character exceeds rustc's byte range")?,
                ),
                bytes: character.width,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let coordinates = postcard::to_allocvec(&(index.native_end, &index.native_starts, &index.characters))
        .map_err(|error| error.to_string())?;
    let hash = SourceFileHash::new_in_memory(SourceFileHashAlgorithm::Blake3, &coordinates);
    Ok(map.new_imported_source_file(
        name,
        hash,
        None,
        stable,
        size,
        size,
        LOCAL_CRATE,
        FreezeLock::new(SourceFileLines::Lines(lines)),
        characters,
        Vec::new(),
        0,
    ))
}

/// Resolve a byte column using only the admitted line and Unicode indexes. A column in another line or inside a
/// scalar is invalid. The EOF coordinate is a valid zero-width span, just as a checked source's EOF is.
pub(super) fn span(source: &SourceFile, point: SourceCoordinate) -> Option<Span> {
    let line = usize::try_from(point.line.checked_sub(1)?).ok()?;
    let column = usize::try_from(point.column.checked_sub(1)?).ok()?;
    let lines = source.lines();
    let start = lines.get(line)?.to_usize();
    let offset = start.checked_add(column)?;
    let end = lines
        .get(line + 1)
        .map_or(source.normalized_source_len.to_usize(), Pos::to_usize);
    if offset > end || (offset == end && line + 1 < lines.len()) {
        return None;
    }
    let previous = source
        .multibyte_chars
        .partition_point(|character| character.pos.to_usize() <= offset);
    let width = match previous.checked_sub(1).and_then(|at| source.multibyte_chars.get(at)) {
        Some(character) if character.pos.to_usize() == offset => usize::from(character.bytes),
        Some(character) if character.pos.to_usize() + usize::from(character.bytes) > offset => return None,
        _ => usize::from(offset < end),
    };
    let low = source.start_pos + BytePos(u32::try_from(offset).ok()?);
    let high = low + BytePos(u32::try_from(width).ok()?);
    Some(Span::new(low, high, SyntaxContext::root(), None))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_mir_plan_native::source_span;
    use incan_semantics_core::executable_representation::{PublicationSource, PublishedFile};
    use incan_semantics_core::native_positions::NativePositionMap;
    use rustc_span::Pos;
    use rustc_span::source_map::{FilePathMapping, SourceMap};

    use crate::spans::{CapturedSourceInput, CapturedSourceNames, CapturedSources, Sources};
    use std::cell::RefCell;
    use std::path::Path;

    /// Generic and lifted spans share one imported registration, use character columns after non-ASCII text, and
    /// retain no source text. BOM, CRLF and end-of-file coordinates obey the same byte-index contract.
    #[test]
    fn published_frames_share_text_free_unicode_positions() -> Result<(), String> {
        rustc_span::create_default_session_globals_then(|| {
            for prefix in ["", "\u{FEFF}"] {
                let text = format!("{prefix}# docs\r\ndef lifted():\r\n    step = (\"é日😀e\u{301}\", 7)\r\n");
                let end = text.find('\n').ok_or("no comment newline")? + 1;
                let first = incan_semantics_core::native_positions::first_line_start(&text);
                let positions = NativePositionMap::from_checked_source(&text, [], [first..end])?;
                let index = Arc::new(
                    PublishedFile::from_source(&PublicationSource {
                        file: "src/lib.incn",
                        text: &text,
                        positions: &positions,
                    })
                    .map_err(|error| error.to_string())?,
                );
                let file = "source/loaves/provider/src/lib.incn";
                let input = CapturedSourceInput {
                    published: Arc::new(BTreeMap::from([(file.into(), Arc::clone(&index))])),
                    ..Default::default()
                };
                let documentation = Arc::clone(input.positions());
                assert!(
                    input.documentation.is_empty(),
                    "dependency maps became authored source inputs"
                );
                let mut capture = CapturedSources {
                    input,
                    registered: BTreeMap::new(),
                    authored: Default::default(),
                    names: CapturedSourceNames::Files,
                };
                let map = SourceMap::new(FilePathMapping::empty());
                let registered = capture
                    .load(&map, file, Path::new(file))?
                    .ok_or("generic source was not registered")?;
                let child = capture
                    .load(&map, file, Path::new(file))?
                    .ok_or("lifted source was not registered")?;
                assert!(Arc::ptr_eq(&registered, &child));
                let sources = Sources {
                    map: &map,
                    documentation: Some(documentation),
                    files: RefCell::new(BTreeMap::from([(file.into(), registered)])),
                };
                let generic = sources
                    .span(&source_span(file, 2, 1))
                    .map_err(|error| error.to_string())?;
                let line = text.lines().nth(2).ok_or("no closure line")?;
                let byte = line.find('7').ok_or("no closure value")?;
                let column = i64::try_from(byte).map_err(|error| error.to_string())? + 1;
                let lifted = sources
                    .span(&source_span(file, 3, column))
                    .map_err(|error| error.to_string())?;
                let owner = map.lookup_char_pos(generic.lo());
                let child = map.lookup_char_pos(lifted.lo());
                assert_eq!(owner.file.stable_id, child.file.stable_id);
                assert!(owner.file.src.is_none());
                assert_eq!(owner.line, 1);
                assert_eq!(child.line, 2);
                assert_eq!(child.col.to_usize() + 1, line[..byte].chars().count() + 1);
                assert_eq!(
                    map.files().len(),
                    1,
                    "generic and lifted spans registered their file twice"
                );
                let unicode =
                    i64::try_from(line.find('é').ok_or("no Unicode scalar")?).map_err(|error| error.to_string())? + 1;
                assert!(sources.span(&source_span(file, 3, unicode + 1)).is_err());
                assert!(sources.span(&source_span(file, 3, column + 50)).is_err());
                assert!(sources.span(&source_span(file, 4, 1)).is_ok());
            }
            Ok(())
        })
    }
}
