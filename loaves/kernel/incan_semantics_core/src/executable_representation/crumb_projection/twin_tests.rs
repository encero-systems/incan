//! The native metadata codec must encode, charge and refuse every executable record as the public Incan codec does.

use std::collections::BTreeSet;

use incan_crumb_codec::crumb::rows::Meta;
use incan_publication_codec::{
    Metadata, PublicationAllowance, decode_executable_publication, encode_executable_publication, encode_value,
    read_value,
};

use super::super::prepare_surface;
use super::super::tests::{body, call, identity, module, publish};
use super::{Kind, encode, fact_metadata, is_crumb, native_budget, open, remaining, restore, split};

type Failure = Box<dyn std::error::Error>;

/// The bytes, elements and depth one encoding or reading may use.
type Limits = (i64, i64, i64);

/// A codec's result, and the bytes and elements it left.
type Outcome<T> = Result<(T, (i64, i64)), String>;

/// More than any record here uses.
const AMPLE: Limits = (1 << 30, 1 << 24, 512);

/// The limits as the allowance both codecs take.
fn allowance((bytes, elements, depth): Limits) -> PublicationAllowance {
    PublicationAllowance { bytes, elements, depth }
}

/// The bytes and elements a codec left.
fn left(allowance: &PublicationAllowance) -> (i64, i64) {
    (allowance.bytes, allowance.elements)
}

/// Encode with the public Incan codec.
fn incan_encoding(value: &Meta, limits: Limits) -> Outcome<Vec<u8>> {
    let (encoded, remaining) = encode_value(&fact_metadata(value.clone()), &allowance(limits))?;
    Ok((encoded, left(&remaining)))
}

/// Encode with the native codec.
fn native_encoding(value: &Meta, limits: Limits) -> Outcome<Vec<u8>> {
    let mut budget = native_budget(&allowance(limits));
    let encoded = encode(value, &mut budget)?;
    Ok((encoded, left(&remaining(&budget))))
}

/// Read with the public Incan codec.
fn incan_reading(encoded: &[u8], limits: Limits) -> Outcome<Metadata> {
    let (value, remaining) = read_value(&"twin".to_owned(), &encoded.to_vec(), &allowance(limits))?;
    Ok((value, left(&remaining)))
}

/// Read with the native codec.
fn native_reading(encoded: &[u8], limits: Limits) -> Outcome<Metadata> {
    let mut budget = native_budget(&allowance(limits));
    let value = restore("twin", encoded, &mut budget)?;
    Ok((fact_metadata(value), left(&remaining(&budget))))
}

/// Compare both directions under ample limits, then with each resource short at up to `cuts` even steps.
fn assert_twins(value: &Meta, cuts: i64) -> Result<(), Failure> {
    let native = native_encoding(value, AMPLE);
    assert_eq!(native, incan_encoding(value, AMPLE));
    let (encoded, encoding_left) = native?;
    let read = native_reading(&encoded, AMPLE);
    assert_eq!(read, incan_reading(&encoded, AMPLE));
    let (_, reading_left) = read?;
    for (spare, reading) in [(encoding_left, false), (reading_left, true)] {
        let used = (AMPLE.0 - spare.0, AMPLE.1 - spare.1);
        let exact = (used.0, used.1, AMPLE.2);
        let mut limits = vec![exact];
        for cut in 0..cuts.min(used.0) {
            limits.push((used.0 * cut / cuts.min(used.0), used.1, AMPLE.2));
        }
        for cut in 0..cuts.min(used.1) {
            limits.push((used.0, used.1 * cut / cuts.min(used.1), AMPLE.2));
        }
        limits.extend((0..8).map(|depth| (used.0, used.1, depth)));
        for limit in limits {
            if reading {
                assert_eq!(
                    native_reading(&encoded, limit),
                    incan_reading(&encoded, limit),
                    "{limit:?}"
                );
            } else {
                assert_eq!(native_encoding(value, limit), incan_encoding(value, limit), "{limit:?}");
            }
        }
        // The exact use suffices, so every cut above is a real shortfall.
        let sufficient = if reading {
            native_reading(&encoded, exact).map(|(_, left)| left)
        } else {
            native_encoding(value, exact).map(|(_, left)| left)
        };
        assert_eq!(sufficient, Ok((0, 0)));
    }
    Ok(())
}

/// One record of every executable model the compiler publishes, produced by the compiler's own writers.
fn executable_records() -> Result<Vec<(Kind, Vec<u8>)>, Failure> {
    let mut caller = body("caller", 1);
    std::sync::Arc::make_mut(&mut caller.block)
        .stmts
        .push(call(identity("größe", 2)));
    let source = module(vec![caller, body("größe", 2)]);
    let public = BTreeSet::from([identity("caller", 1)]);
    let surface = publish(&source, &public)?;
    let (index, payload) = split(&surface, 1 << 20)?;
    let mut compiled = source.clone();
    compiled.bodies.iter_mut().for_each(|body| body.type_parameters.clear());
    let archive = prepare_surface(&[compiled], "probe", "1.2.3", &public, &BTreeSet::new(), true, None)?.checked_bodies;
    let mut records = vec![
        (Kind::Index, index.to_vec()),
        (Kind::Module, super::super::encode_module(&source)?),
        (
            Kind::NativeDeclarations,
            super::super::encode_native_declaration(&source.bodies)?,
        ),
    ];
    for (kind, mut rest) in [(Kind::Declaration, payload), (Kind::CheckedBody, archive.as_slice())] {
        while is_crumb(rest) {
            let (record, following) = split(rest, 1 << 20)?;
            // The archive ends with the catalog of the bodies before it.
            let catalog = matches!(kind, Kind::CheckedBody) && !is_crumb(following);
            records.push((if catalog { Kind::BodyCatalog } else { kind }, record.to_vec()));
            rest = following;
        }
    }
    Ok(records)
}

/// Every model's record has the same bytes, charges and refusals through both codecs.
#[test]
fn executable_records_match_the_incan_codec() -> Result<(), Failure> {
    let records = executable_records()?;
    let models: BTreeSet<_> = records.iter().map(|(kind, _)| kind.model().1).collect();
    assert_eq!(models.len(), 6, "every executable model needs a record: {models:?}");
    for (kind, record) in &records {
        let (selector, model) = kind.model();
        let value = open(*kind, record.clone())?;
        assert_eq!(&super::publish(selector, model, &value)?, record);
        let twin = encode_executable_publication(&selector.to_vec(), model.to_owned(), &fact_metadata(value.clone()))?;
        assert_eq!(&twin, record, "{model}");
        assert_twins(&value, 60)?;
    }
    Ok(())
}

/// A damaged record is refused, or read, exactly as the Incan reader does it, whichever byte is damaged.
#[test]
fn damaged_records_match_the_incan_reader() -> Result<(), Failure> {
    let records = executable_records()?;
    let (kind, record) = records
        .iter()
        .min_by_key(|(_, record)| record.len())
        .ok_or("no records")?;
    let (selector, model) = kind.model();
    let compare = |damaged: Vec<u8>| {
        let twin = decode_executable_publication(&selector.to_vec(), &model.to_owned(), &damaged);
        assert_eq!(open(*kind, damaged).map(fact_metadata), twin);
    };
    for position in 0..record.len() {
        compare(record[..position].to_vec());
        for damage in [1, 0x80, 0xff] {
            let mut damaged = record.clone();
            damaged[position] ^= damage;
            compare(damaged);
        }
    }
    Ok(())
}

/// Values at the edges of the grammar: integer widths, empty and multi-byte text, key order and refused keys.
#[test]
fn boundary_values_match_the_incan_codec() -> Result<(), Failure> {
    let map = |entries: &[(&str, i128)]| {
        Meta::Map(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), Meta::Integer(*value)))
                .collect(),
        )
    };
    let integers = [
        0,
        1,
        -1,
        63,
        64,
        -64,
        -65,
        255,
        256,
        1 << 62,
        -(1 << 63),
        1 << 100,
        i128::MAX,
        i128::MIN,
    ];
    assert_twins(&Meta::List(integers.map(Meta::Integer).to_vec()), 400)?;
    let texts = ["", "a", "é", "日本語", "\u{10ffff}", &"long".repeat(64)];
    assert_twins(&Meta::List(texts.map(|text| Meta::Text(text.to_owned())).to_vec()), 400)?;
    assert_twins(
        &Meta::List(vec![
            Meta::Null,
            Meta::Boolean(true),
            Meta::Boolean(false),
            Meta::Binary(vec![0; 200]),
            Meta::Binary(Vec::new()),
            Meta::Symbol("größe".to_owned()),
            Meta::List(Vec::new()),
            Meta::Map(Vec::new()),
            map(&[("zeta", 3), ("alpha", 1), ("größe", 2)]),
        ]),
        400,
    )?;
    for refused in [
        map(&[("not a name", 1)]),
        map(&[("", 1)]),
        map(&[("twice", 1), ("other", 2), ("twice", 3)]),
        map(&[("twice", 1), ("twice", 2), ("not a name", 3)]),
        // A name must be in its composed form.
        map(&[("gro\u{308}ße", 1)]),
    ] {
        let twin = incan_encoding(&refused, AMPLE);
        assert!(twin.is_err(), "{refused:?}");
        assert_eq!(native_encoding(&refused, AMPLE), twin);
        for bytes in 0..120 {
            let limits = (bytes, AMPLE.1, AMPLE.2);
            assert_eq!(
                native_encoding(&refused, limits),
                incan_encoding(&refused, limits),
                "{bytes}"
            );
        }
    }
    Ok(())
}
