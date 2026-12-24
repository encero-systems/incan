//! The Loaf interfaces a checked namespace was checked against, offered beside a namespace that a key selected.
//!
//! A namespace a source graph selects is witnessed by the graph's receipts. A namespace Oven selects by a key alone (a
//! test module, whose unit has no source graph) carries this row instead, so the compiler can compare each interface
//! the namespace read with the one it loaded for this unit before it admits the namespace.

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, items, text};
use internal_models_bindings::{Description, Value};
use sha2::{Digest, Sha256};

const SELECTOR: &[u8] = b"nsloa1\x00";
const MAX_ROW_BYTES: usize = 1_048_576;

/// The row's model and version. A reader that keys stored rows names it, so a row of an earlier model is never
/// selected.
pub const NAMESPACE_LOAF_INTERFACES_MODEL: &str = "incan.checked-namespace-loaf-interfaces/1";

/// One Loaf a namespace read: its key in the unit and the interface digest the namespace was checked against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoafInterfaceRead {
    pub loaf: String,
    pub interface: String,
}

/// The row: the module and the Loaf interfaces it was checked against, sorted by Loaf key.
fn description() -> Description {
    model_description(
        SELECTOR,
        NAMESPACE_LOAF_INTERFACES_MODEL,
        &[
            ModelField::new(b"loaves", "loaves", "list<tuple<string,string>>"),
            ModelField::new(b"module", "module", "string"),
        ],
    )
}

/// The page a request offers one keyed namespace on: `namespace-<SHA-256 of its project-relative source>`.
pub fn keyed_namespace_page(source: &str) -> String {
    format!("namespace-{:x}", Sha256::digest(source.as_bytes()))
}

/// The page beside [`keyed_namespace_page`] that names the Loaf interfaces of that namespace.
pub fn namespace_loaf_interfaces_page(source: &str) -> String {
    format!("namespace-loaves-{:x}", Sha256::digest(source.as_bytes()))
}

/// Encode the interfaces `module` was checked against: `loaves[i]` read `interfaces[i]`. Keys are unique.
pub fn encode_namespace_loaf_interfaces(
    module: &str,
    loaves: &[String],
    interfaces: &[String],
) -> Result<Vec<u8>, String> {
    if module.is_empty() || loaves.len() != interfaces.len() {
        return Err("malformed namespace Loaf interfaces".into());
    }
    let mut pairs = loaves.iter().zip(interfaces).collect::<Vec<_>>();
    pairs.sort();
    if pairs
        .iter()
        .any(|(loaf, interface)| loaf.is_empty() || interface.is_empty())
        || pairs.windows(2).any(|pair| pair[0].0 == pair[1].0)
    {
        return Err("malformed namespace Loaf interfaces".into());
    }
    let values = pairs
        .into_iter()
        .map(|(loaf, interface)| Value::Tuple(vec![Value::Text(loaf.clone()), Value::Text(interface.clone())]))
        .collect();
    let encoded = encode_graph_row(
        SELECTOR,
        &description(),
        vec![
            required_value(b"loaves", Value::List(values)),
            required_value(b"module", Value::Text(module.to_owned())),
        ],
    )?;
    if encoded.len() > MAX_ROW_BYTES {
        return Err("namespace Loaf interfaces exceed their byte limit".into());
    }
    Ok(encoded)
}

/// Decode the interfaces of `module`; a row that names another module is refused.
pub fn decode_namespace_loaf_interfaces(encoded: &[u8], module: &str) -> Result<Vec<LoafInterfaceRead>, String> {
    if encoded.len() > MAX_ROW_BYTES {
        return Err("namespace Loaf interfaces exceed their byte limit".into());
    }
    let [loaves, recorded]: [_; 2] = decode_graph_row(encoded, SELECTOR, &description(), 2)?
        .try_into()
        .map_err(|_| "namespace Loaf interfaces have the wrong field count".to_owned())?;
    if text(&recorded.value)? != module {
        return Err("namespace Loaf interfaces name another module".into());
    }
    items(&loaves.value)?
        .iter()
        .map(|item| match item {
            Value::Tuple(fields) if fields.len() == 2 => Ok(LoafInterfaceRead {
                loaf: text(&fields[0])?,
                interface: text(&fields[1])?,
            }),
            _ => Err("malformed namespace Loaf interface".to_owned()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_loaf_interfaces_round_trip_sorted_and_bound_to_their_module() -> Result<(), String> {
        let loaves = ["std".to_owned(), "cells".to_owned()];
        let interfaces = ["facts b".to_owned(), "facts a".to_owned()];
        let encoded = encode_namespace_loaf_interfaces("tests/test_a.incn", &loaves, &interfaces)?;
        let decoded = decode_namespace_loaf_interfaces(&encoded, "tests/test_a.incn")?;
        let expected = [("cells", "facts a"), ("std", "facts b")]
            .map(|(loaf, interface)| LoafInterfaceRead {
                loaf: loaf.into(),
                interface: interface.into(),
            })
            .to_vec();
        assert_eq!(decoded, expected);
        assert!(decode_namespace_loaf_interfaces(&encoded, "tests/test_b.incn").is_err());
        let duplicate = ["std".to_owned(), "std".to_owned()];
        assert!(encode_namespace_loaf_interfaces("tests/test_a.incn", &duplicate, &interfaces).is_err());
        Ok(())
    }
}
