//! Native planning inputs published beside one checked editable namespace.

use crate::checker_field_grammar::full_digest;
use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, integer, number, text_value};
use internal_models_bindings::{Description, Value};

const ROW: &[u8] = b"nslay2\x00";

/// Inputs and witnesses carried by a successful checked namespace.
pub struct NamespaceLayoutRecord {
    /// Digest of the complete checked namespace value produced alongside these layouts.
    pub namespace: String,
    /// Source layouts in identity order, with their checked input identities for rechecking this namespace.
    pub layouts: Vec<LayoutWitness>,
    /// Checked free callable inputs sorted by the selected frame's node identity.
    pub frames: Vec<PlanFrameWitness>,
}

/// Exact input to a free callable's Plan key, with the positions of that revision stored beside its meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanFrameWitness {
    /// The checked Body IR owner id in the selected namespace revision.
    pub owner: String,
    /// Stable, overload-qualified declaration identity independent of source positions.
    pub declaration: String,
    /// Semantic digest of the checked frame, computed once by its producer.
    pub meaning: String,
    /// One-based line of the declaration.
    pub line: i64,
    /// One-based byte column of the declaration.
    pub column: i64,
    /// Exact node placements in stable traversal order, with lines relative to the declaration.
    pub positions: Vec<(i64, i64)>,
}

/// One model or enum and its witness, with the exact declaration serialization that can prove it again.
pub struct LayoutWitness {
    /// The compiler's canonical symbol token. Also identifies whether this declaration is a model or enum.
    pub identity: String,
    /// Digest of the exact producer input, used only when checking rebuilt the enclosing namespace.
    pub input: String,
    /// The lowering's specialization and layout version digests.
    pub witness: (String, String),
}

/// Describe the durable Crumb planning companion, without imposing a schema on executable Body IR.
fn description() -> Description {
    model_description(
        ROW,
        "incan.compiler.namespace-layouts/2",
        &[
            ModelField::new(
                b"frames",
                "frames",
                "list<tuple<string,string,string,i64,i64,list<tuple<i64,i64>>>>",
            ),
            ModelField::new(b"layout", "layouts", "list<tuple<string,string,string,string>>"),
            ModelField::new(b"ns____", "namespace", "string"),
        ],
    )
}

/// A layout companion can stand beside one exact namespace and name each admitted declaration once.
fn validate(namespace: &str, layouts: &[LayoutWitness], frames: &[PlanFrameWitness]) -> Result<(), String> {
    if !full_digest(&format!("sha256:{namespace}")) {
        return Err("invalid checked namespace layout companion".into());
    }
    let mut previous = "";
    let mut declarations = std::collections::BTreeSet::new();
    for frame in frames {
        if frame.owner.as_str() <= previous
            || frame.declaration.is_empty()
            || !declarations.insert(&frame.declaration)
            || !full_digest(&frame.meaning)
            || frame.line <= 0
            || frame.column <= 0
            || frame.positions.last() != Some(&(0, frame.column))
            || frame
                .positions
                .iter()
                .any(|(line, column)| *line < 1 - frame.line || *column <= 0)
        {
            return Err("invalid or unordered namespace Plan frame witness".into());
        }
        previous = &frame.owner;
    }
    let mut previous = "";
    for row in layouts {
        let (specialization, version) = &row.witness;
        if row.identity.as_str() <= previous
            || !full_digest(&row.input)
            || !full_digest(specialization)
            || !full_digest(version)
        {
            return Err("invalid or unordered checked layout witness".into());
        }
        previous = &row.identity;
    }
    Ok(())
}

/// Encode the planning companion beside its selected namespace. Frame placements stay owned by the active planner.
pub fn encode_namespace_layouts(
    namespace: String,
    layouts: Vec<LayoutWitness>,
    frames: &[PlanFrameWitness],
) -> Result<Vec<u8>, String> {
    validate(&namespace, &layouts, frames)?;
    let layouts = layouts
        .into_iter()
        .map(|row| {
            let (specialization, version) = row.witness;
            Value::Tuple(vec![
                Value::Text(row.identity),
                Value::Text(row.input),
                Value::Text(specialization),
                Value::Text(version),
            ])
        })
        .collect();
    encode_graph_row(
        ROW,
        &description(),
        vec![
            required_value(b"frames", Value::List(frames.iter().map(encode_frame).collect())),
            required_value(b"layout", Value::List(layouts)),
            required_value(b"ns____", Value::Text(namespace)),
        ],
    )
}

/// Encode a frame witness as a typed tuple of identity, meaning and positions.
fn encode_frame(frame: &PlanFrameWitness) -> Value {
    let positions = frame
        .positions
        .iter()
        .map(|&(line, column)| Value::Tuple(vec![integer(line), integer(column)]));
    Value::Tuple(vec![
        Value::Text(frame.owner.clone()),
        Value::Text(frame.declaration.clone()),
        Value::Text(frame.meaning.clone()),
        integer(frame.line),
        integer(frame.column),
        Value::List(positions.collect()),
    ])
}

/// Read positioned checked facts without instantiating or deserializing their executable frame.
fn decode_frame(row: Value) -> Result<PlanFrameWitness, String> {
    let Value::Tuple(row) = row else {
        return Err("expected a namespace Plan frame tuple".into());
    };
    let [owner, declaration, meaning, line, column, positions]: [_; 6] =
        row.try_into().map_err(|_| "invalid namespace Plan frame tuple")?;
    let Value::List(positions) = positions else {
        return Err("expected a namespace Plan positions list".into());
    };
    let positions = positions
        .into_iter()
        .map(|position| {
            let Value::Tuple(position) = position else {
                return Err("expected a namespace Plan node position".into());
            };
            let [line, column]: [_; 2] = position
                .try_into()
                .map_err(|_| "invalid namespace Plan node position")?;
            Ok((number(&line)?, number(&column)?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(PlanFrameWitness {
        owner: text_value(owner)?,
        declaration: text_value(declaration)?,
        meaning: text_value(meaning)?,
        line: number(&line)?,
        column: number(&column)?,
        positions,
    })
}

/// Read a bounded companion. Its namespace digest still needs to be matched to the selected producer value.
pub fn decode_namespace_layouts(bytes: &[u8]) -> Result<NamespaceLayoutRecord, String> {
    let [frames, layouts, namespace]: [_; 3] = decode_graph_row(bytes, ROW, &description(), 3)?
        .try_into()
        .map_err(|_| "invalid checked namespace layout fields")?;
    let Value::List(layouts) = layouts.value else {
        return Err("invalid checked namespace layout inventory".into());
    };
    let layouts = layouts
        .into_iter()
        .map(|row| {
            let Value::Tuple(row) = row else {
                return Err("expected a checked layout tuple".into());
            };
            let [identity, input, specialization, version]: [_; 4] =
                row.try_into().map_err(|_| "invalid checked layout tuple")?;
            Ok(LayoutWitness {
                identity: text_value(identity)?,
                input: text_value(input)?,
                witness: (text_value(specialization)?, text_value(version)?),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let record = NamespaceLayoutRecord {
        namespace: text_value(namespace.value)?,
        layouts,
        frames: match frames.value {
            Value::List(rows) => rows.into_iter().map(decode_frame).collect::<Result<_, _>>()?,
            _ => return Err("invalid namespace Plan frame inventory".into()),
        },
    };
    validate(&record.namespace, &record.layouts, &record.frames)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::{PlanFrameWitness, decode_namespace_layouts, encode_namespace_layouts};

    /// Keep a stable owner and exact positioned inputs, and refuse a projection that loses its final owner node.
    #[test]
    fn namespace_plan_frame_witness_round_trips() -> Result<(), String> {
        let namespace = "3a".repeat(32);
        let mut frame = PlanFrameWitness {
            owner: "declaration:fixture@15..24".to_owned(),
            declaration: "fixture::answer|fn()->int".to_owned(),
            meaning: format!("sha256:{}", "bc".repeat(32)),
            line: 3,
            column: 7,
            positions: vec![(-1, 4), (1, 8), (0, 7)],
        };
        let encoded = encode_namespace_layouts(namespace.clone(), Vec::new(), std::slice::from_ref(&frame))?;
        let decoded = decode_namespace_layouts(&encoded)?;
        assert_eq!(decoded.namespace, namespace);
        assert_eq!(decoded.frames, vec![frame.clone()]);
        assert!(decoded.layouts.is_empty());
        frame.positions.pop();
        assert!(encode_namespace_layouts(namespace, Vec::new(), &[frame]).is_err());
        Ok(())
    }
}
