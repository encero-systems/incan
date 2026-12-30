//! Explicit source-coordinate adapters for the declared positioned packet; no source text is reconstructed.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_semantics_core::executable_representation::{PublishedCharacter, PublishedFile};
use incan_semantics_core::native_positions::{AnchorPoint, NativePositionMap, ScalarCoordinate, SourceCoordinate};

pub(super) type Elisions = Vec<(i64, i64, Vec<(i64, i64, i64, i64)>)>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Traverse each checked elision once and retain both byte and scalar anchor coordinates.
pub(super) fn elisions(positions: &NativePositionMap) -> Result<Elisions> {
    positions
        .elided_ranges()
        .zip(positions.anchors())
        .map(|(range, anchors)| {
            Ok((
                i64::try_from(range.start)?,
                i64::try_from(range.end)?,
                anchors
                    .into_iter()
                    .map(|point| {
                        (
                            point.bytes.line,
                            point.bytes.column,
                            point.scalars.line,
                            point.scalars.column,
                        )
                    })
                    .collect(),
            ))
        })
        .collect()
}

/// Rebuild the map only from admitted typed extents and its four endpoints, without decoding another record.
pub(super) fn restore_elisions(elisions: Elisions) -> Result<NativePositionMap> {
    let elisions = elisions
        .into_iter()
        .map(|(start, end, points)| {
            let points = points
                .into_iter()
                .map(|(line, column, scalar_line, scalar_column)| AnchorPoint {
                    bytes: SourceCoordinate { line, column },
                    scalars: ScalarCoordinate {
                        line: scalar_line,
                        column: scalar_column,
                    },
                })
                .collect::<Vec<_>>();
            let points = <[AnchorPoint; 4]>::try_from(points)
                .map_err(|_| "positioned source elision requires four anchors; prepare the request again")?;
            Ok((usize::try_from(start)?..usize::try_from(end)?, points))
        })
        .collect::<Result<Vec<_>>>()?;
    NativePositionMap::from_retained_elisions(elisions).map_err(Into::into)
}

/// Project each authored file map once; strings are copied only into the owning Incan boundary model.
pub(super) fn documentation(value: crate::spans::NativeDocumentation) -> Result<Vec<(String, Elisions)>> {
    value
        .into_iter()
        .map(|(file, positions)| Ok((file, elisions(&positions)?)))
        .collect()
}

/// Restore the unique authored file maps without overwriting duplicate source evidence.
pub(super) fn restore_documentation(value: Vec<(String, Elisions)>) -> Result<crate::spans::NativeDocumentation> {
    let mut maps = BTreeMap::new();
    for (file, positions) in value {
        if maps.insert(file, restore_elisions(positions)?).is_some() {
            return Err("positioned native handoff repeats a documented file; prepare the request again".into());
        }
    }
    Ok(maps)
}

/// Project each shared text-free source index once into the owning boundary model; no source text is materialized.
pub(super) fn published(value: crate::spans::PublishedSources) -> Result<Vec<internal_models::PositionedSourceIndex>> {
    value
        .into_iter()
        .map(|(file, source)| {
            Ok(internal_models::PositionedSourceIndex {
                file,
                starts: source.starts.to_vec(),
                end: i64::try_from(source.end)?,
                elisions: elisions(&source.positions)?,
                native_starts: source
                    .native_starts
                    .iter()
                    .copied()
                    .map(i64::try_from)
                    .collect::<std::result::Result<_, _>>()?,
                characters: source
                    .characters
                    .iter()
                    .map(|point| Ok((i64::try_from(point.offset)?, i64::from(point.width))))
                    .collect::<Result<_>>()?,
                native_end: i64::try_from(source.native_end)?,
            })
        })
        .collect()
}

/// Restore one owner allocation per file and share it with the worker's ordinary source registration path.
pub(super) fn restore_published(
    value: Vec<internal_models::PositionedSourceIndex>,
) -> Result<crate::spans::PublishedSources> {
    let mut sources = BTreeMap::new();
    for source in value {
        let index = PublishedFile {
            starts: source.starts.into(),
            end: usize::try_from(source.end)?,
            positions: restore_elisions(source.elisions)?,
            native_starts: source
                .native_starts
                .into_iter()
                .map(usize::try_from)
                .collect::<std::result::Result<_, _>>()?,
            characters: source
                .characters
                .into_iter()
                .map(|(offset, width)| {
                    let width = u8::try_from(width)?;
                    if !(2..=4).contains(&width) {
                        return Err(
                            "positioned native source has an invalid Unicode width; prepare the request again".into(),
                        );
                    }
                    Ok(PublishedCharacter {
                        offset: usize::try_from(offset)?,
                        width,
                    })
                })
                .collect::<Result<_>>()?,
            native_end: usize::try_from(source.native_end)?,
        };
        if sources.insert(source.file, Arc::new(index)).is_some() {
            return Err("positioned native handoff repeats a published file; prepare the request again".into());
        }
    }
    Ok(sources)
}
