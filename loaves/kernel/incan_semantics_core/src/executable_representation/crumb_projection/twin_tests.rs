//! Concrete executable records admit only their declared typed sharing pools.

use std::collections::BTreeSet;

use super::super::prepare_surface;
use super::super::tests::{body, call, identity, module, publish};
use super::{Kind, is_typed, split};

type Failure = Box<dyn std::error::Error>;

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
    ];
    for (kind, mut rest) in [(Kind::Declaration, payload), (Kind::CheckedBody, archive.as_slice())] {
        while is_typed(rest) {
            let (record, following) = split(rest, 1 << 20)?;
            // The archive ends with the catalog of the bodies before it.
            let catalog = matches!(kind, Kind::CheckedBody) && !is_typed(following);
            records.push((if catalog { Kind::BodyCatalog } else { kind }, record.to_vec()));
            rest = following;
        }
    }
    Ok(records)
}

/// Each compiler-owned producer uses a different fixed root and refuses an explicitly selected other form.
#[test]
fn executable_records_match_the_incan_codec() -> Result<(), Failure> {
    let records = executable_records()?;
    let models: BTreeSet<_> = records.iter().map(|(kind, _)| kind.label()).collect();
    assert_eq!(models.len(), 5, "every executable model needs a record");
    for (kind, record) in &records {
        super::super::typed_pools::validate(*kind, record)?;
        let mut payload = super::body(record)?.to_vec();
        payload[0] ^= 1;
        let refusal = super::super::typed_pools::validate(*kind, &super::frame(&payload)?)
            .err()
            .ok_or("unknown selected form was accepted")?
            .to_string();
        assert!(refusal.contains(kind.label()));
        assert!(refusal.contains("differs from selected form"));
        let found = hex::encode(&payload[..32]);
        assert!(refusal.contains(&found), "{refusal}");
    }
    Ok(())
}

/// The typed record refuses every truncated prefix and a changed authenticated root item.
#[test]
fn damaged_records_match_the_incan_reader() -> Result<(), Failure> {
    let records = executable_records()?;
    let (kind, record) = records
        .iter()
        .min_by_key(|(_, record)| record.len())
        .ok_or("no records")?;
    for length in 0..record.len() {
        assert!(super::super::typed_pools::validate(*kind, &record[..length]).is_err());
    }
    let mut payload = super::body(record)?.to_vec();
    let mut catalog = 32;
    while payload[catalog] >= 128 {
        catalog += 1;
    }
    catalog += 1;
    payload[catalog] = 0xff;
    assert!(super::super::typed_pools::validate(*kind, &super::frame(&payload)?).is_err());
    Ok(())
}

/// Scalars retain wide integer and floating-bit domains within the closed declared pool grammar.
#[test]
fn boundary_values_match_the_incan_codec() -> Result<(), Failure> {
    super::super::typed_pools::assert_scalar_boundaries()?;
    Ok(())
}
