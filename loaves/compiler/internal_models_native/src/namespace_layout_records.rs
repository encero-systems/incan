//! Native planning inputs published beside one checked editable namespace.

use std::collections::BTreeSet;
use std::sync::Arc;

use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, decode_incan_symbol_identity, encode_incan_symbol_identity,
};

use crate::checker_field_grammar::full_digest;
use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, integer, number, text_value};
use internal_models_bindings::{Description, Value};

const ROW: &[u8] = b"nslay4\x00";

/// Inputs and witnesses carried by a successful checked namespace.
#[derive(Debug)]
pub struct NamespaceLayoutRecord {
    /// Digest of the complete checked namespace value produced alongside these layouts.
    pub namespace: String,
    /// Source layouts in identity order, with their checked input identities for rechecking this namespace.
    pub layouts: Vec<LayoutWitness>,
    /// Checked free callable inputs sorted by the selected frame's node identity.
    pub frames: Arc<[PlanFrameWitness]>,
    /// Positioned canonical targets of imported calls, in canonical order without duplicate locators.
    pub call_targets: Arc<[CanonicalSymbolId]>,
    /// Typed checked storage and member selections with their own Crumb description.
    pub nominal_frames: Vec<u8>,
    /// Declaration, dependency and layout inputs needed before a Plan product can be selected.
    pub preparation: NamespacePreparationRecord,
}

/// Checked facts consumed while assembling a program, before it demands an executable body.
#[derive(Debug, Default)]
pub struct NamespacePreparationRecord {
    /// The namespace's declaration tables and callable signatures, with exact scope references.
    pub declarations: Vec<u8>,
    /// First source position of each selected call target, in canonical target order.
    pub calls: Vec<NamespaceCallSite>,
    /// Exact Rust layouts constructed by checked statements, in canonical path order.
    pub constructed_rust: BTreeSet<String>,
    /// Checked calls where an inherited method supplies its receiver to an explicit argument.
    pub receiver_calls: Vec<NamespaceReceiverCall>,
}

/// One checked dependency call with the original diagnostic position.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamespaceCallSite {
    /// The declaration selected by checking.
    pub target: CanonicalSymbolId,
    /// Whether this is a named function call, which can add a missing Loaf root.
    pub named: bool,
    /// Byte positions in the namespace's exact captured source.
    pub span: HirSourceSpan,
}

/// Exact argument slot and source position of a receiver use in an authored method.
#[derive(Debug, PartialEq, Eq)]
pub struct NamespaceReceiverCall {
    /// Method whose executable supplied the checked argument.
    pub method: CanonicalSymbolId,
    /// Declaration receiving the argument.
    pub target: CanonicalSymbolId,
    /// Receiver argument's parameter index in that declaration.
    pub slot: usize,
    /// Current coordinates of the originating call.
    pub span: HirSourceSpan,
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
#[derive(Debug)]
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
        "incan.compiler.namespace-layouts/4",
        &[
            ModelField::new(b"calls_", "call_targets", "list<string>"),
            ModelField::new(
                b"frames",
                "frames",
                "list<tuple<string,string,string,i64,i64,list<tuple<i64,i64>>>>",
            ),
            ModelField::new(b"layout", "layouts", "list<tuple<string,string,string,string>>"),
            ModelField::new(b"ns____", "namespace", "string"),
            ModelField::new(
                b"prep__",
                "preparation",
                "tuple<binary,list<tuple<string,boolean,i64,i64>>,list<string>,list<tuple<string,string,i64,i64,i64>>>",
            ),
            ModelField::new(b"types_", "nominal_frames", "binary"),
        ],
    )
}

/// A layout companion can stand beside one exact namespace and name each admitted declaration once.
fn validate(namespace: &str, layouts: &[LayoutWitness], frames: &[PlanFrameWitness]) -> Result<(), String> {
    if !full_digest(&format!("sha256:{namespace}")) {
        return Err("invalid checked namespace layout companion".into());
    }
    let mut previous = "";
    for frame in frames {
        if frame.owner.as_str() <= previous
            || frame.declaration.is_empty()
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
    call_targets: BTreeSet<CanonicalSymbolId>,
    nominal_frames: Vec<u8>,
    preparation: NamespacePreparationRecord,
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
            required_value(
                b"calls_",
                Value::List(
                    call_targets
                        .iter()
                        .map(|target| Value::Text(encode_incan_symbol_identity(target)))
                        .collect(),
                ),
            ),
            required_value(b"frames", Value::List(frames.iter().map(encode_frame).collect())),
            required_value(b"layout", Value::List(layouts)),
            required_value(b"ns____", Value::Text(namespace)),
            required_value(b"prep__", encode_preparation(preparation)?),
            required_value(b"types_", Value::Binary(nominal_frames)),
        ],
    )
}

/// Write declaration bytes, call positions and Rust construction paths as distinct planning inputs.
fn encode_preparation(preparation: NamespacePreparationRecord) -> Result<Value, String> {
    let calls = preparation
        .calls
        .into_iter()
        .map(|site| {
            let start = i64::try_from(site.span.start).map_err(|error| error.to_string())?;
            let end = i64::try_from(site.span.end).map_err(|error| error.to_string())?;
            Ok(Value::Tuple(vec![
                Value::Text(encode_incan_symbol_identity(&site.target)),
                Value::Boolean(site.named),
                integer(start),
                integer(end),
            ]))
        })
        .collect::<Result<_, String>>()?;
    Ok(Value::Tuple(vec![
        Value::Binary(preparation.declarations),
        Value::List(calls),
        Value::List(preparation.constructed_rust.into_iter().map(Value::Text).collect()),
        Value::List(
            preparation
                .receiver_calls
                .into_iter()
                .map(encode_receiver_call)
                .collect::<Result<_, _>>()?,
        ),
    ]))
}

/// Restore the checked facts in canonical order, refusing duplicate call sites or invalid source ranges.
fn decode_preparation(value: Value) -> Result<NamespacePreparationRecord, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid namespace preparation record".into());
    };
    let [
        Value::Binary(declarations),
        Value::List(calls),
        Value::List(paths),
        Value::List(receiver_calls),
    ]: [_; 4] = fields.try_into().map_err(|_| "invalid namespace preparation fields")?
    else {
        return Err("invalid namespace preparation fields".into());
    };
    let mut sites: Vec<NamespaceCallSite> = Vec::with_capacity(calls.len());
    for call in calls {
        let Value::Tuple(fields) = call else {
            return Err("invalid namespace call site".into());
        };
        let [target, Value::Boolean(named), start, end]: [_; 4] =
            fields.try_into().map_err(|_| "invalid namespace call site fields")?
        else {
            return Err("invalid namespace call site fields".into());
        };
        let target = decode_incan_symbol_identity(&text_value(target)?)
            .map_err(|error| error.to_string())?
            .ok_or("namespace call site has no canonical target")?;
        let start = usize::try_from(number(&start)?).map_err(|error| error.to_string())?;
        let end = usize::try_from(number(&end)?).map_err(|error| error.to_string())?;
        if start > end || sites.last().is_some_and(|last| last.target >= target) {
            return Err("invalid or unordered namespace call site".into());
        }
        sites.push(NamespaceCallSite {
            target,
            named,
            span: HirSourceSpan::new(start, end),
        });
    }
    let mut constructed_rust = BTreeSet::new();
    for path in paths {
        let path = text_value(path)?;
        if path.is_empty() || constructed_rust.last().is_some_and(|last| last >= &path) {
            return Err("invalid or unordered namespace constructed Rust layout".into());
        }
        constructed_rust.insert(path);
    }
    Ok(NamespacePreparationRecord {
        declarations,
        calls: sites,
        constructed_rust,
        receiver_calls: receiver_calls
            .into_iter()
            .map(decode_receiver_call)
            .collect::<Result<_, _>>()?,
    })
}

/// Position a checked receiver use beside the declarations that supply and accept the argument.
fn encode_receiver_call(call: NamespaceReceiverCall) -> Result<Value, String> {
    let index = |value: usize| i64::try_from(value).map(integer).map_err(|error| error.to_string());
    Ok(Value::Tuple(vec![
        Value::Text(encode_incan_symbol_identity(&call.method)),
        Value::Text(encode_incan_symbol_identity(&call.target)),
        index(call.slot)?,
        index(call.span.start)?,
        index(call.span.end)?,
    ]))
}

/// Recover a checked receiver use and its referents, without loading either callable's statements.
fn decode_receiver_call(value: Value) -> Result<NamespaceReceiverCall, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid namespace receiver call".into());
    };
    let [method, target, slot, start, end] = fields
        .try_into()
        .map_err(|_| "invalid namespace receiver call fields")?;
    let identity = |value| {
        decode_incan_symbol_identity(&text_value(value)?)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "namespace receiver call has no canonical identity".to_owned())
    };
    let index = |value| usize::try_from(number(&value)?).map_err(|error| error.to_string());
    let start = index(start)?;
    let end = index(end)?;
    if start > end {
        return Err("invalid namespace receiver call coordinates".into());
    }
    Ok(NamespaceReceiverCall {
        method: identity(method)?,
        target: identity(target)?,
        slot: index(slot)?,
        span: HirSourceSpan::new(start, end),
    })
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
    let [calls, frames, layouts, namespace, preparation, nominal_frames]: [_; 6] =
        decode_graph_row(bytes, ROW, &description(), 6)?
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
    let Value::List(calls) = calls.value else {
        return Err("invalid namespace call-target inventory".into());
    };
    let call_targets = decode_call_targets(calls)?;
    let Value::Binary(nominal_frames) = nominal_frames.value else {
        return Err("invalid namespace nominal frame payload".into());
    };
    let record = NamespaceLayoutRecord {
        namespace: text_value(namespace.value)?,
        layouts,
        frames: match frames.value {
            Value::List(rows) => rows
                .into_iter()
                .map(decode_frame)
                .collect::<Result<Vec<_>, _>>()?
                .into(),
            _ => return Err("invalid namespace Plan frame inventory".into()),
        },
        call_targets,
        nominal_frames,
        preparation: decode_preparation(preparation.value)?,
    };
    validate(&record.namespace, &record.layouts, &record.frames)?;
    Ok(record)
}

/// Authenticate the checked canonical locator roster before it can steer dependency rebinding.
fn decode_call_targets(rows: Vec<Value>) -> Result<Arc<[CanonicalSymbolId]>, String> {
    let mut previous = Vec::with_capacity(rows.len());
    for row in rows {
        let token = text_value(row)?;
        let identity = decode_incan_symbol_identity(&token)
            .map_err(|error| error.to_string())?
            .ok_or("namespace call target has no canonical identity")?;
        if previous.last().is_some_and(|last| last >= &identity) {
            return Err("invalid or unordered namespace call targets".into());
        }
        previous.push(identity);
    }
    Ok(previous.into())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{NamespacePreparationRecord, PlanFrameWitness, decode_namespace_layouts, encode_namespace_layouts};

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
        let encoded = encode_namespace_layouts(
            namespace.clone(),
            Vec::new(),
            std::slice::from_ref(&frame),
            BTreeSet::new(),
            Vec::new(),
            NamespacePreparationRecord::default(),
        )?;
        let decoded = decode_namespace_layouts(&encoded)?;
        assert_eq!(decoded.namespace, namespace);
        assert_eq!(decoded.frames.as_ref(), std::slice::from_ref(&frame));
        assert!(decoded.layouts.is_empty());
        frame.positions.pop();
        assert!(
            encode_namespace_layouts(
                namespace,
                Vec::new(),
                &[frame],
                BTreeSet::new(),
                Vec::new(),
                NamespacePreparationRecord::default(),
            )
            .is_err()
        );
        Ok(())
    }
}
