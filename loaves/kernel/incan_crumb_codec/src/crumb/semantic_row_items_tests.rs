//! Bare items read back under the dictionary they were written with, under a larger one, and never under a dictionary
//! that describes what they reach differently.

use super::{Closures, closure_digest, read_item, write_item};
use crate::crumb::columns::Budget;
use crate::crumb::hash::{Field, Value};
use crate::crumb::rows::{Meta, Stored, admit_written};

/// A record description with one required canonical field of the given stored type.
fn described(nominal: &[u8], path: &str, storage: &str) -> Meta {
    let member = Meta::Map(vec![
        ("id".into(), Meta::Binary(b"field1".to_vec())),
        ("name".into(), Meta::Text("value".into())),
        ("type".into(), Meta::Text(storage.into())),
        ("canonical".into(), Meta::Boolean(true)),
        ("absent".into(), Meta::Text("required".into())),
        ("properties".into(), Meta::Map(Vec::new())),
    ]);
    Meta::Map(vec![
        ("kind".into(), Meta::Text("Record".into())),
        ("nominal".into(), Meta::Binary(nominal.to_vec())),
        ("path".into(), Meta::Text(path.into())),
        ("properties".into(), Meta::Map(Vec::new())),
        ("fields".into(), Meta::List(vec![member])),
    ])
}

/// The reached inner record.
fn amount(path: &str) -> Meta {
    described(b"record\x00", path, "i8")
}

/// The root, which reaches `amount` through its one field.
fn wrapper() -> Meta {
    described(b"wrappr\x00", "example.Wrapper", "record@7265636f7264")
}

/// A description the root never reaches, whose selector sorts before both others.
fn unrelated() -> Meta {
    described(b"aaaaaa\x00", "example.Unrelated", "boolean")
}

/// A budget of 16 MiB, a million elements and a depth of 64, which no value of these tests reaches.
fn budget() -> Budget {
    Budget::new(1 << 24, 1 << 20, 64)
}

/// Admit the descriptions as a writer does, in selector order.
fn dictionary(descriptions: Vec<Meta>) -> Result<Vec<Stored>, &'static str> {
    admit_written(
        descriptions.into_iter().map(|meta| (meta, false)).collect(),
        &[],
        &mut budget(),
    )
}

/// The one canonical field these tests write, holding `value`.
fn field(value: Value) -> Field {
    Field {
        identity: b"field1".to_vec(),
        canonical: true,
        absent: 'r',
        value,
    }
}

/// One root value holding one nested record.
fn wrapped(number: u128) -> Value {
    Value::Record(vec![field(Value::Record(vec![field(Value::Integer(false, number))]))])
}

/// The position of the description `nominal` in `dictionary`; refuses a description it does not hold.
fn slot(dictionary: &[Stored], nominal: &[u8]) -> Result<usize, &'static str> {
    dictionary
        .iter()
        .position(|entry| entry.key == nominal)
        .ok_or("no such description")
}

/// Write the wrapped value as an item under the dictionary of `descriptions`.
fn item(descriptions: Vec<Meta>, number: u128) -> Result<Vec<u8>, &'static str> {
    let dictionary = dictionary(descriptions)?;
    write_item(
        slot(&dictionary, b"wrappr\x00")?,
        &wrapped(number),
        &dictionary,
        &Closures::default(),
        &mut budget(),
    )
}

#[test]
fn an_item_reads_back_and_writes_again_to_the_same_bytes() -> Result<(), &'static str> {
    let dictionary = dictionary(vec![amount("example.Amount"), wrapper()])?;
    let written = item(vec![amount("example.Amount"), wrapper()], 7)?;
    let read = read_item(&written, &dictionary, &Closures::default(), None, &mut budget())
        .map_err(|refusal| refusal.category)?;
    assert_eq!(read.slot, slot(&dictionary, b"wrappr\x00")?);
    assert_eq!(read.origin + read.length, written.len());
    assert_eq!(
        write_item(read.slot, &read.value, &dictionary, &Closures::default(), &mut budget())?,
        written
    );
    Ok(())
}

#[test]
fn an_item_does_not_depend_on_descriptions_its_root_does_not_reach() -> Result<(), &'static str> {
    // The added description sorts first, so every slot moves; the item's bytes stay the same.
    let old = item(vec![amount("example.Amount"), wrapper()], 9)?;
    let larger = vec![unrelated(), amount("example.Amount"), wrapper()];
    assert_eq!(item(larger.clone(), 9)?, old);
    let dictionary = dictionary(larger)?;
    let read =
        read_item(&old, &dictionary, &Closures::default(), None, &mut budget()).map_err(|refusal| refusal.category)?;
    assert_eq!(read.slot, slot(&dictionary, b"wrappr\x00")?);
    assert_eq!(
        write_item(read.slot, &read.value, &dictionary, &Closures::default(), &mut budget())?,
        old
    );
    Ok(())
}

#[test]
fn an_item_is_refused_under_a_dictionary_that_describes_what_it_reaches_differently() -> Result<(), &'static str> {
    let written = item(vec![amount("example.Amount"), wrapper()], 5)?;
    // Same selector, other content: the bytes would mean something else under it.
    let changed = dictionary(vec![amount("example.Renamed"), wrapper()])?;
    let refusal = read_item(&written, &changed, &Closures::default(), None, &mut budget())
        .err()
        .ok_or("read under another dictionary")?;
    assert_eq!((refusal.category, refusal.offset), ("description_mismatch", 9));
    let original = dictionary(vec![amount("example.Amount"), wrapper()])?;
    let changed_root = slot(&changed, b"wrappr\x00")?;
    assert_ne!(
        closure_digest(changed_root, &changed, &mut budget())?,
        closure_digest(slot(&original, b"wrappr\x00")?, &original, &mut budget())?
    );
    Ok(())
}

#[test]
fn an_item_without_its_root_or_with_damaged_bytes_is_refused() -> Result<(), &'static str> {
    let dictionary_without_root = dictionary(vec![amount("example.Amount")])?;
    let full = dictionary(vec![amount("example.Amount"), wrapper()])?;
    let written = item(vec![amount("example.Amount"), wrapper()], 5)?;
    let category = |data: &[u8], dictionary: &[Stored]| {
        read_item(data, dictionary, &Closures::default(), None, &mut budget())
            .err()
            .map(|refusal| refusal.category)
    };
    assert_eq!(
        category(&written, &dictionary_without_root),
        Some("missing_description")
    );
    assert!(category(&written[..written.len() - 1], &full).is_some());
    let mut trailing = written.clone();
    trailing.push(0);
    assert!(category(&trailing, &full).is_some());
    let mut format = written.clone();
    format[0] = 2;
    assert_eq!(category(&format, &full), Some("unsupported_profile"));
    assert_eq!(category(&[], &full), Some("truncated"));
    Ok(())
}

#[test]
fn an_item_read_is_refused_when_its_allowance_is_too_small() -> Result<(), &'static str> {
    let full = dictionary(vec![amount("example.Amount"), wrapper()])?;
    let written = item(vec![amount("example.Amount"), wrapper()], 5)?;
    let mut small = Budget::new(1 << 24, 4, 64);
    let refusal = read_item(&written, &full, &Closures::default(), None, &mut small)
        .err()
        .ok_or("read past its allowance")?;
    assert_eq!(refusal.category, "limit_exceeded");
    Ok(())
}

#[test]
fn a_dictionary_computes_each_roots_closure_once() -> Result<(), &'static str> {
    let full = dictionary(vec![amount("example.Amount"), wrapper()])?;
    let root = slot(&full, b"wrappr\x00")?;
    let closures = Closures::default();
    let written: Vec<_> = (0..20)
        .map(|number| write_item(root, &wrapped(number), &full, &closures, &mut budget()))
        .collect::<Result<_, _>>()?;
    for item in &written {
        read_item(item, &full, &closures, None, &mut budget()).map_err(|refusal| refusal.category)?;
    }
    assert_eq!(closures.len(), 1);
    // A cached closure is still the closure: an item written with a fresh cache reads under the warm one.
    let fresh = write_item(root, &wrapped(3), &full, &Closures::default(), &mut budget())?;
    assert_eq!(fresh, written[3]);
    // A warm cache charges what a cold one does, so an allowance admits the same items either way.
    let mut cold = budget();
    read_item(&fresh, &full, &Closures::default(), None, &mut cold).map_err(|refusal| refusal.category)?;
    let mut warm = budget();
    read_item(&fresh, &full, &closures, None, &mut warm).map_err(|refusal| refusal.category)?;
    assert_eq!(cold.left(), warm.left());
    Ok(())
}
