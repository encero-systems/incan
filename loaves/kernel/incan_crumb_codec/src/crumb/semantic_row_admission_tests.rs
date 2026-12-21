//! Controls for reference admission work and the ordering of malformed dictionary refusals.

use super::{Budget, Meta, Span, admit, admit_written, at, read_entries};
use crate::crumb::{hash, row_write, wide_count};

/// A minimal record D with a distinct closed K, suitable for an empty row envelope.
fn description(index: usize) -> Meta {
    described_at(index, format!("record/scale/{index}"))
}

/// Give the same closed selector a distinct path, and therefore a distinct description digest.
fn described_at(index: usize, path: String) -> Meta {
    let mut nominal = format!("{index:06x}").into_bytes();
    nominal.push(0);
    Meta::Map(vec![
        ("kind".into(), Meta::Text("Record".into())),
        ("nominal".into(), Meta::Binary(nominal)),
        ("path".into(), Meta::Text(path)),
        ("properties".into(), Meta::Map(Vec::new())),
        ("fields".into(), Meta::List(Vec::new())),
    ])
}

/// Encode the given description order without sorting it, recording the last descriptor's offset.
fn dictionary(ordered: &[Meta], indexes: &[usize]) -> Result<(Vec<u8>, usize), &'static str> {
    let mut budget = Budget::new(u64::MAX, u64::MAX, 128);
    let mut encoded = Vec::new();
    let mut offset = 0;
    hash::unsigned(&mut encoded, wide_count(indexes.len()));
    for &index in indexes {
        offset = encoded.len();
        let entry = admit(ordered[index].clone(), false, &[], &mut budget)?;
        encoded.extend(row_write::encode_entry(&entry).ok_or("cannot encode description")?);
    }
    Ok((encoded, offset))
}

/// Charge one supplied selector probe per input while keeping duplicate, order and malformed evidence distinct.
#[test]
fn reference_admission_remains_bounded_and_preserves_refusal_order() -> Result<(), &'static str> {
    const DESCRIPTIONS: usize = 512;
    let supplied: Vec<_> = (0..DESCRIPTIONS).map(description).collect();
    let indices: Vec<_> = (0..DESCRIPTIONS).collect();
    let (encoded, _) = dictionary(&supplied, &indices)?;
    const SAMPLE: usize = 16;
    let (sample, _) = dictionary(&supplied, &indices[..SAMPLE])?;
    let mut sample_budget = Budget::new(u64::MAX, u64::MAX, 128);
    read_entries(&mut Span::new(&sample, 0), &supplied, &[], &mut sample_budget).map_err(|refusal| refusal.category)?;
    let elements_per_description =
        (u64::MAX - sample_budget.left().1).div_ceil(u64::try_from(SAMPLE).map_err(|_| "sample is too large")?);
    let mut budget = Budget::new(
        u64::MAX,
        (elements_per_description + 16) * u64::try_from(DESCRIPTIONS).map_err(|_| "sample is too large")?,
        128,
    );
    let admitted =
        read_entries(&mut Span::new(&encoded, 0), &supplied, &[], &mut budget).map_err(|refusal| refusal.category)?;
    assert_eq!(admitted.len(), DESCRIPTIONS);

    for (indices, refusal) in [([0, 2, 0], "duplicate_selector"), ([0, 2, 1], "description_order")] {
        let (encoded, offset) = dictionary(&supplied, &indices)?;
        assert_eq!(
            read_entries(&mut Span::new(&encoded, 0), &supplied, &[], &mut budget).err(),
            Some(at(refusal, offset))
        );
    }
    let supplied = [description(0), Meta::Null, description(1)];
    let (first, _) = dictionary(&supplied, &[0])?;
    assert!(read_entries(&mut Span::new(&first, 0), &supplied, &[], &mut budget).is_ok());
    let (later, offset) = dictionary(&supplied, &[0, 2])?;
    assert_eq!(
        read_entries(&mut Span::new(&later, 0), &supplied, &[], &mut budget).err(),
        Some(at("invalid_description", offset))
    );
    let supplied = [
        described_at(0, "record/earlier".to_owned()),
        description(1),
        described_at(0, "record/selected".to_owned()),
    ];
    let (encoded, _) = dictionary(&supplied, &[2, 1])?;
    let entries =
        read_entries(&mut Span::new(&encoded, 0), &supplied, &[], &mut budget).map_err(|refusal| refusal.category)?;
    assert_eq!(entries[0].supplied, Some(2));
    assert_eq!(entries[1].supplied, Some(1));

    let writer_input = vec![(description(2), false), (description(0), true), (description(1), false)];
    let written = admit_written(writer_input, &[], &mut budget)?;
    assert!(written.windows(2).all(|pair| pair[0].key < pair[1].key));
    assert!(written[0].inline);
    let duplicate = vec![(description(1), true), (description(1), false), (Meta::Null, false)];
    assert_eq!(
        admit_written(duplicate, &[], &mut budget).err(),
        Some("duplicate_selector")
    );
    Ok(())
}
