//! Record-local text atoms for the typed checker-field tuples. No atom table outlives its selected owner.

use std::collections::BTreeMap;

use internal_models_bindings::{IntegerValue, Value};

use super::{CanonicalField, CodecFault, FAMILIES, MAX_CHECKER_ROW_BYTES, MAX_FIELDS};
use CodecFault::{Limit, Malformed};

/// Index the text once, then emit each field as its grammar family, node, selector and ordered value indices.
/// Family ordinals follow `FAMILIES`; changing that order requires another checker schema.
pub(super) fn encode(fields: &[CanonicalField]) -> Result<(Value, Value), CodecFault> {
    // ---- Collect the record's distinct text ----
    let mut atoms = BTreeMap::<&str, u32>::new();
    let mut expanded = 0;
    for field in fields {
        for text in std::iter::once(field.node.as_str())
            .chain(std::iter::once(field.selector.as_str()))
            .chain(field.values.iter().map(String::as_str))
        {
            charge_text(&mut expanded, text)?;
            atoms.entry(text).or_default();
        }
    }
    for (index, slot) in atoms.values_mut().enumerate() {
        *slot = u32::try_from(index).map_err(|_| Limit)?;
    }

    // ---- Project fields through their stable atom indices ----
    let mut rows = Vec::with_capacity(fields.len());
    for field in fields {
        let family = FAMILIES
            .iter()
            .position(|family| *family == field.family)
            .ok_or(Malformed)?;
        rows.push(Value::Tuple(vec![
            unsigned(u32::try_from(family).map_err(|_| Limit)?),
            atom_index(&atoms, &field.node)?,
            atom_index(&atoms, &field.selector)?,
            Value::List(
                field
                    .values
                    .iter()
                    .map(|text| atom_index(&atoms, text))
                    .collect::<Result<_, _>>()?,
            ),
        ]));
    }

    // ---- Transfer each distinct text into the encoded value once ----
    let texts = atoms.into_keys().map(|text| Value::Text(text.to_owned())).collect();
    Ok((Value::List(texts), Value::List(rows)))
}

/// Emit an index using the schema's unsigned domain, independent of host integer width.
fn unsigned(value: u32) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(value)))
}

/// Resolve one already collected text atom without copying its payload into a field tuple.
fn atom_index(atoms: &BTreeMap<&str, u32>, text: &str) -> Result<Value, CodecFault> {
    atoms.get(text).copied().map(unsigned).ok_or(Malformed)
}

/// Refuse an index outside the schema's u32 domain before using it as a native offset.
fn index(value: &Value) -> Result<usize, CodecFault> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err(Malformed);
    };
    let value = u32::try_from(*value).map_err(|_| Malformed)?;
    usize::try_from(value).map_err(|_| Malformed)
}

/// Read a sorted, unique atom table and reconstruct bounded field primitives. Every atom must be used, so each
/// logical field list has one representation, and a compact input cannot expand into unbounded retained text.
pub(super) fn decode(texts: &Value, rows: &Value) -> Result<Vec<CanonicalField>, CodecFault> {
    let (Value::List(texts), Value::List(rows)) = (texts, rows) else {
        return Err(Malformed);
    };
    if rows.len() > MAX_FIELDS {
        return Err(Limit);
    }

    // ---- Validate the canonical text table ----
    let mut atoms = Vec::with_capacity(texts.len());
    for text in texts {
        let Value::Text(text) = text else {
            return Err(Malformed);
        };
        if atoms.last().is_some_and(|previous: &&str| *previous >= text.as_str()) {
            return Err(Malformed);
        }
        atoms.push(text.as_str());
    }

    // ---- Reconstruct the selected field primitives ----
    let mut reader = AtomReader {
        atoms: &atoms,
        used: vec![false; atoms.len()],
        expanded: 0,
    };
    let mut fields = Vec::with_capacity(rows.len());
    for row in rows {
        let Value::Tuple(parts) = row else {
            return Err(Malformed);
        };
        let [family, node, selector, Value::List(values)] = parts.as_slice() else {
            return Err(Malformed);
        };
        if values.len() > MAX_FIELDS {
            return Err(Limit);
        }
        fields.push(CanonicalField {
            family: FAMILIES.get(index(family)?).ok_or(Malformed)?.to_string(),
            node: reader.text(node)?,
            selector: reader.text(selector)?,
            values: values
                .iter()
                .map(|value| reader.text(value))
                .collect::<Result<_, _>>()?,
        });
    }
    if reader.used.contains(&false) {
        return Err(Malformed);
    }
    Ok(fields)
}

/// The selected table's borrowed text and the cumulative allocation allowance for its native projection.
struct AtomReader<'a> {
    atoms: &'a [&'a str],
    used: Vec<bool>,
    expanded: usize,
}

impl AtomReader<'_> {
    /// Validate an exact atom and charge its expanded bytes before allocating the native field's owned text.
    fn text(&mut self, value: &Value) -> Result<String, CodecFault> {
        let slot = index(value)?;
        let text = self.atoms.get(slot).ok_or(Malformed)?;
        charge_text(&mut self.expanded, text)?;
        self.used[slot] = true;
        Ok((*text).to_owned())
    }
}

/// Apply the same expanded-text allowance at both boundaries, even when the indexed wire form is much smaller.
fn charge_text(expanded: &mut usize, text: &str) -> Result<(), CodecFault> {
    *expanded = expanded.checked_add(text.len()).ok_or(Limit)?;
    if i64::try_from(*expanded).map_err(|_| Limit)? > MAX_CHECKER_ROW_BYTES {
        return Err(Limit);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CanonicalField, CodecFault, MAX_CHECKER_ROW_BYTES, Value, charge_text, decode, encode, unsigned};

    /// Atom tables and indices have one canonical representation and preserve bounded native allocation.
    #[test]
    fn indexed_fields_require_exact_atoms() -> Result<(), String> {
        let fields = vec![CanonicalField {
            family: "type".into(),
            node: "node".into(),
            selector: "expr".into(),
            values: vec!["named".into(), "SomeLongNominalName".into()],
        }];
        let (texts, rows) = encode(&fields).map_err(|error| format!("{error:?}"))?;
        assert_eq!(decode(&texts, &rows).map_err(|error| format!("{error:?}"))?, fields);
        let Value::List(mut atoms) = texts.clone() else {
            return Err("missing atoms".into());
        };
        atoms.swap(0, 1);
        assert_eq!(decode(&Value::List(atoms), &rows), Err(CodecFault::Malformed));
        let Value::List(mut atoms) = texts.clone() else {
            return Err("missing atoms".into());
        };
        atoms.push(Value::Text("unused".into()));
        assert_eq!(decode(&Value::List(atoms), &rows), Err(CodecFault::Malformed));
        let Value::List(mut atoms) = texts.clone() else {
            return Err("missing atoms".into());
        };
        atoms.insert(0, atoms[0].clone());
        assert_eq!(decode(&Value::List(atoms), &rows), Err(CodecFault::Malformed));
        let Value::List(mut tuples) = rows else {
            return Err("missing rows".into());
        };
        let Value::Tuple(parts) = &mut tuples[0] else {
            return Err("missing tuple".into());
        };
        parts[1] = unsigned(u32::MAX);
        assert_eq!(decode(&texts, &Value::List(tuples)), Err(CodecFault::Malformed));
        let mut expanded = usize::try_from(MAX_CHECKER_ROW_BYTES).map_err(|error| error.to_string())?;
        assert_eq!(charge_text(&mut expanded, "x"), Err(CodecFault::Limit));
        Ok(())
    }
}
