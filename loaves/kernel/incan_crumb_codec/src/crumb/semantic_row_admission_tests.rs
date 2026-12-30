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
    prepared_root_checks_only_each_selected_row()?;
    borrowed_ranges_do_not_spend_materialization_allowance()?;
    Ok(())
}

/// Retaining nested ranges is free, while hostile lengths, counts, depth and materialization still fail early.
fn borrowed_ranges_do_not_spend_materialization_allowance() -> Result<(), &'static str> {
    // ---- Retained ranges share their backing ----
    let encoded = [4, 1, 2, 3, 4];
    let mut budget = Budget::new(1, 16, 8);
    let mut cursor = Span::new(&encoded, 0);
    assert_eq!(
        cursor.frame(&mut budget).map_err(|error| error.category)?,
        &[1, 2, 3, 4]
    );
    assert_eq!(budget.left(), (0, 15));
    let mut nested = Span::new(&encoded[1..], 1);
    assert_eq!(
        nested.take(4, &mut budget).map_err(|error| error.category)?,
        &[1, 2, 3, 4]
    );
    assert_eq!(budget.left(), (0, 15));

    // ---- Hostile declarations refuse before allocation ----
    let mut budget = Budget::new(64, 64, 8);
    let mut hostile = Span::new(&[127], 0);
    assert_eq!(hostile.frame(&mut budget).err(), Some(at("truncated", 1)));
    let mut hostile = Span::new(&[1, 0], 0);
    assert_eq!(
        crate::crumb::row_cursor::read_index(&mut hostile, 4_000_000_000, &mut budget).err(),
        Some(at("limit_exceeded", 0)),
    );
    let nested = [5, 1, 5, 1, 5, 1, 0];
    let mut budget = Budget::new(64, 64, 2);
    assert_eq!(
        super::read_node(&mut Span::new(&nested, 0), &mut budget).err(),
        Some(at("limit_exceeded", 4))
    );

    // ---- Materialized text and mapped binary have distinct ownership ----
    let mut budget = Budget::new(4, 16, 8);
    assert_eq!(
        crate::crumb::row_cursor::read_text(&mut Span::new(&[3, 65, 66, 67], 0), &mut budget)
            .map_err(|error| error.category)?,
        "ABC"
    );
    assert_eq!(budget.left(), (0, 15));
    let backing = hash::RowView::new(vec![3, 65, 66, 67]);
    let mut budget = Budget::new(1, 16, 8);
    let value = crate::crumb::row_cells::cell(
        &hash::Node::Scalar("binary".into()),
        backing.as_bytes(),
        0,
        &[],
        Some(&backing),
        &mut budget,
    )
    .map_err(|error| error.category)?;
    assert!(matches!(value, hash::Value::Binary(hash::Binary::Mapped(_))));
    assert_eq!(budget.left(), (0, 14));
    let mut budget = Budget::new(2, 16, 8);
    assert_eq!(
        crate::crumb::row_cursor::read_text(&mut Span::new(&[3, 65, 66, 67], 0), &mut budget).err(),
        Some(at("limit_exceeded", 0))
    );
    Ok(())
}

/// A large fixed description is charged once; repeated rows spend only envelope and field-index work.
fn prepared_root_checks_only_each_selected_row() -> Result<(), &'static str> {
    let source = described_at(0, "x".repeat(8192));
    let mut budget = Budget::new(u64::MAX, u64::MAX, 128);
    let dictionary = admit_written(vec![(source.clone(), false)], &[], &mut budget)?;
    let root = dictionary[0].key.clone();
    let rows = super::Rows {
        dictionary: dictionary.into(),
        records: vec![super::Record {
            slot: 0,
            value: hash::Value::Record(Vec::new()),
            read_allowance: None,
            origin: 0,
            length: 0,
        }],
        sealed: false,
        consumed: 0,
    };
    let encoded = row_write::write_rows(&rows).ok_or("cannot encode prepared-root control")?;
    let prepared = super::PreparedRecordRoot::prepare(vec![source.clone()], &root, &mut budget)?;
    for _ in 0..3 {
        let mut selected = Budget::new(512, 32, 128);
        prepared
            .admit(&encoded, &mut selected)
            .map_err(|error| error.category)?;
    }
    let inputs = super::ReadInputs {
        supplied: std::slice::from_ref(&source),
        encoded_descriptions: None,
        kinds: &[],
        require_sealed: false,
        exact: true,
    };
    let mut ordinary = Budget::new(1_048_576, 65536, 128);
    super::admit_record_root(&encoded, &inputs, &root, &mut ordinary).map_err(|error| error.category)?;
    assert!(
        1_048_576 - ordinary.left().0 > 8192,
        "ordinary admission repeats description work"
    );
    let mut description_bytes = Vec::new();
    super::encode_metadata(&source, &mut description_bytes, &mut budget)?;
    let supplied = vec![description_bytes];
    let metadata: std::sync::Arc<[Meta]> = vec![source].into();
    let cached = super::ReadInputs {
        supplied: &metadata,
        encoded_descriptions: Some((&supplied, &metadata)),
        kinds: &[],
        require_sealed: false,
        exact: true,
    };
    super::admit_record_root(&encoded, &cached, &root, &mut budget).map_err(|error| error.category)?;
    let retained = super::cached_reference_metadata(&supplied).ok_or("singleton description was not retained")?;
    assert!(std::sync::Arc::ptr_eq(&metadata, &retained));
    let mut changed = encoded.clone();
    changed[20] ^= 1;
    assert!(
        prepared.admit(&changed, &mut budget).is_err(),
        "the exact dictionary still binds every row"
    );
    let mut trailing = encoded;
    trailing.push(0);
    assert!(
        prepared.admit(&trailing, &mut budget).is_err(),
        "the selected extent must finish exactly"
    );
    Ok(())
}
