//! Native planning inputs published beside one checked editable namespace.

use std::collections::BTreeSet;
use std::sync::Arc;

use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, decode_checked_declaration_identity, encode_checked_declaration_identity,
};

use crate::checker_field_grammar::full_digest;
use crate::crumb_rows::{ModelField, admit_rows_view, model_description, required_value};
use crate::graph_crumb_fields::{
    MAX_GRAPH_RECORD_BYTES, encode_graph_row, graph_read_budget, integer, number, text_value,
};
use internal_models_bindings::{
    Description, DescriptionMode, MappedView, RowSet, Value, binary_field_at, binary_message, read_field_at, row_count,
    row_descriptions, row_field_count, row_key,
};

const LEGACY_ROW: &[u8] = b"nslay5\x00";
const ROW: &[u8] = b"nslay6\x00";

/// Refusals while admitting the exact namespace planning companion.
#[derive(Debug, Clone)]
pub enum NamespaceLayoutAdmissionError {
    /// The companion failed its size, shape, selector, or field checks.
    Admission(String),
    /// The companion refers to a different executable namespace.
    Owner,
}

impl std::fmt::Display for NamespaceLayoutAdmissionError {
    /// Render the codec detail or explain the ownership mismatch.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admission(detail) => formatter.write_str(detail),
            Self::Owner => formatter.write_str("namespace planning companion disagrees with the selected namespace"),
        }
    }
}

impl std::error::Error for NamespaceLayoutAdmissionError {}

/// The authenticated companion's backing. Each consumer opens only its own fields.
pub struct NamespaceLayoutRecord {
    rows: RowSet,
}

/// The producer's declaration payload and the preparation facts published beside it.
#[derive(Debug, Default)]
pub struct NamespacePlanningProjection {
    /// The namespace's declaration tables and callable signatures, with exact scope references.
    pub declarations: Vec<u8>,
    /// Canonical declaration selectors and their original positions in the checked projection.
    pub declaration_index: DeclarationIndex,
    /// Call and construction facts used independently of the declaration tables.
    pub preparation: NamespacePreparationRecord,
    /// Ordered frame facts shared with the resolved binding projection and encoded by the layout publisher.
    pub nominal_frames: Vec<crate::namespace_nominal_records::NominalFrameFacts>,
}

/// Exact positions in the three declaration lists consulted by inherited receivers.
#[derive(Debug, Default)]
pub struct DeclarationIndex {
    /// Class declarations carrying inherited method edges.
    pub extensions: Vec<(CanonicalSymbolId, usize)>,
    /// Authored bodies indexed by complete canonical identity.
    pub bodies: Vec<(CanonicalSymbolId, usize)>,
    /// Declaration-only callables indexed by complete canonical identity.
    pub callables: Vec<(CanonicalSymbolId, usize)>,
}

/// Checked facts consumed while assembling a program, before it demands an executable body.
#[derive(Debug, Default)]
pub struct NamespacePreparationRecord {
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
fn description(indexed: bool) -> Description {
    let mut fields = vec![
        ModelField::new(b"calls_", "call_targets", "list<string>"),
        ModelField::new(b"decls_", "declarations", "binary"),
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
            "tuple<list<tuple<string,boolean,i64,i64>>,list<string>,list<tuple<string,string,i64,i64,i64>>>",
        ),
        ModelField::new(b"types_", "nominal_frames", "binary"),
    ];
    if indexed {
        fields.push(ModelField::new(
            b"declix",
            "declaration_positions",
            "tuple<list<tuple<string,i64>>,list<tuple<string,i64>>,list<tuple<string,i64>>>",
        ));
        return model_description(ROW, "incan.compiler.namespace-layouts/6", &fields);
    }
    model_description(LEGACY_ROW, "incan.compiler.namespace-layouts/5", &fields)
}

/// A layout companion can stand beside one exact namespace and name each admitted declaration once.
fn validate_frames(frames: &[PlanFrameWitness]) -> Result<(), String> {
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
    Ok(())
}

/// Validate layout versions and their exact checked input witnesses in producer order.
fn validate_layouts(layouts: &[LayoutWitness]) -> Result<(), String> {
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
    projection: NamespacePlanningProjection,
) -> Result<Vec<u8>, String> {
    if !full_digest(&format!("sha256:{namespace}")) {
        return Err("invalid checked namespace layout companion".into());
    }
    validate_layouts(&layouts)?;
    validate_frames(frames)?;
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
        &description(true),
        vec![
            required_value(
                b"calls_",
                Value::List(
                    call_targets
                        .iter()
                        .map(|target| Value::Text(encode_checked_declaration_identity(target)))
                        .collect(),
                ),
            ),
            required_value(b"decls_", Value::Binary(projection.declarations)),
            required_value(b"declix", encode_declaration_index(projection.declaration_index)?),
            required_value(b"frames", Value::List(frames.iter().map(encode_frame).collect())),
            required_value(b"layout", Value::List(layouts)),
            required_value(b"ns____", Value::Text(namespace)),
            required_value(b"prep__", encode_preparation(projection.preparation)?),
            required_value(b"types_", Value::Binary(nominal_frames)),
        ],
    )
}

/// Persist only the canonical keys and the original row positions of receiver-relevant declarations.
fn encode_declaration_index(index: DeclarationIndex) -> Result<Value, String> {
    [index.extensions, index.bodies, index.callables]
        .into_iter()
        .map(|rows| {
            rows.into_iter()
                .map(|(identity, position)| {
                    Ok(Value::Tuple(vec![
                        Value::Text(encode_checked_declaration_identity(&identity)),
                        integer(i64::try_from(position).map_err(|error| error.to_string())?),
                    ]))
                })
                .collect::<Result<_, String>>()
                .map(Value::List)
        })
        .collect::<Result<_, String>>()
        .map(Value::Tuple)
}

/// Restore the position directory without reading any checked declaration payload.
fn decode_declaration_index(value: Value) -> Result<DeclarationIndex, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid namespace declaration directory".into());
    };
    let [extensions, bodies, callables]: [_; 3] = fields
        .try_into()
        .map_err(|_| "invalid namespace declaration directory")?;
    let decode = |rows| {
        let Value::List(rows) = rows else {
            return Err("invalid namespace declaration index".into());
        };
        rows.into_iter()
            .map(|row| {
                let Value::Tuple(fields) = row else {
                    return Err("invalid namespace declaration position".into());
                };
                let [target, position]: [_; 2] = fields
                    .try_into()
                    .map_err(|_| "invalid namespace declaration position")?;
                let target = decode_checked_declaration_identity(&text_value(target)?)
                    .map_err(|error| error.to_string())?
                    .ok_or("namespace declaration position has no canonical identity")?;
                let position = usize::try_from(number(&position)?).map_err(|error| error.to_string())?;
                Ok((target, position))
            })
            .collect::<Result<Vec<_>, String>>()
    };
    Ok(DeclarationIndex {
        extensions: decode(extensions)?,
        bodies: decode(bodies)?,
        callables: decode(callables)?,
    })
}

/// Write the call positions and Rust construction paths used by preparation.
fn encode_preparation(preparation: NamespacePreparationRecord) -> Result<Value, String> {
    let calls = preparation
        .calls
        .into_iter()
        .map(|site| {
            let start = i64::try_from(site.span.start).map_err(|error| error.to_string())?;
            let end = i64::try_from(site.span.end).map_err(|error| error.to_string())?;
            Ok(Value::Tuple(vec![
                Value::Text(encode_checked_declaration_identity(&site.target)),
                Value::Boolean(site.named),
                integer(start),
                integer(end),
            ]))
        })
        .collect::<Result<_, String>>()?;
    Ok(Value::Tuple(vec![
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
    let [Value::List(calls), Value::List(paths), Value::List(receiver_calls)]: [_; 3] =
        fields.try_into().map_err(|_| "invalid namespace preparation fields")?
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
        let target = decode_checked_declaration_identity(&text_value(target)?)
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
        Value::Text(encode_checked_declaration_identity(&call.method)),
        Value::Text(encode_checked_declaration_identity(&call.target)),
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
        decode_checked_declaration_identity(&text_value(value)?)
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

impl NamespaceLayoutRecord {
    /// Open a request-owned companion that has already been checked against its issued file digest.
    pub fn open_owned(mut bytes: Vec<u8>, expected_namespace: &str) -> Result<Self, String> {
        let owner = internal_models_bindings::take_mapped_bytes(&mut bytes)?;
        let view = internal_models_bindings::complete_view(&owner).ok_or("missing mapped namespace companion")?;
        Self::open(&view, expected_namespace).map_err(|error| error.to_string())
    }

    /// Validate one bounded companion against the executable digest selected by the same graph snapshot.
    pub fn open(view: &MappedView, expected_namespace: &str) -> Result<Self, NamespaceLayoutAdmissionError> {
        use NamespaceLayoutAdmissionError::{Admission, Owner};
        let mut budget = graph_read_budget().map_err(Admission)?;
        let rows = admit_rows_view(
            view,
            &vec![description(true), description(false)],
            MAX_GRAPH_RECORD_BYTES,
            &mut budget,
        )
        .map_err(Admission)?;
        let dictionary = row_descriptions(&rows, &mut budget).map_err(|error| Admission(binary_message(&error)))?;
        if row_count(&rows) != 1
            || !matches!(dictionary.as_slice(), [entry] if entry.mode == DescriptionMode::Reference)
            || !matches!(
                (row_key(&rows, 0).as_slice(), row_field_count(&rows, 0)),
                (ROW, 8) | (LEGACY_ROW, 7)
            )
        {
            return Err(Admission("invalid checked namespace layout fields".into()));
        }
        let record = Self { rows };
        let namespace = text_value(record.field(b"ns____").map_err(Admission)?).map_err(Admission)?;
        if namespace != expected_namespace || !full_digest(&format!("sha256:{namespace}")) {
            return Err(Owner);
        }
        Ok(record)
    }

    /// Decode one requested field of the admitted companion.
    fn field(&self, key: &[u8; 6]) -> Result<Value, String> {
        read_field_at(&self.rows, 0, &key.to_vec(), &mut graph_read_budget()?).map_err(|error| binary_message(&error))
    }

    /// Lend the immutable bytes of an admitted binary field to its own prepared reader.
    fn binary(&self, key: &[u8; 6]) -> Result<MappedView, String> {
        binary_field_at(&self.rows, 0, &key.to_vec(), &mut graph_read_budget()?).map_err(|error| binary_message(&error))
    }

    /// Lend the declaration projection without reconstructing the companion's other fields.
    pub fn declarations(&self) -> Result<MappedView, String> {
        self.binary(b"decls_")
    }

    /// Read the position directory from current companions. Older companions have no directory.
    pub fn declaration_index(&self) -> Result<Option<DeclarationIndex>, String> {
        if row_key(&self.rows, 0) == LEGACY_ROW {
            return Ok(None);
        }
        decode_declaration_index(self.field(b"declix")?).map(Some)
    }

    /// Lend the nominal frame inputs without requiring the positioned Plan key roster.
    pub fn nominal_frames(&self) -> Result<MappedView, String> {
        self.binary(b"types_")
    }

    /// Decode only the retained layout witnesses and their checked producer inputs.
    pub fn layouts(&self) -> Result<Vec<LayoutWitness>, String> {
        let layouts = decode_layouts(self.field(b"layout")?)?;
        validate_layouts(&layouts)?;
        Ok(layouts)
    }

    /// Decode only the checked inputs to ordinary and generic Plan keys.
    pub fn frames(&self) -> Result<Arc<[PlanFrameWitness]>, String> {
        self.owned_frames().map(Into::into)
    }

    /// Decode the checked Plan key inputs for a caller that owns the new module roster.
    pub fn owned_frames(&self) -> Result<Vec<PlanFrameWitness>, String> {
        let Value::List(rows) = self.field(b"frames")? else {
            return Err("invalid namespace Plan frame inventory".into());
        };
        let frames = rows.into_iter().map(decode_frame).collect::<Result<Vec<_>, _>>()?;
        validate_frames(&frames)?;
        Ok(frames)
    }

    /// Decode only the positioned import locators that can require rebinding.
    pub fn call_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, String> {
        let Value::List(calls) = self.field(b"calls_")? else {
            return Err("invalid namespace call-target inventory".into());
        };
        decode_call_targets(calls)
    }

    /// Decode call and construction facts independently of its declarations, Plan keys, and layout witnesses.
    pub fn preparation(&self) -> Result<NamespacePreparationRecord, String> {
        decode_preparation(self.field(b"prep__")?)
    }
}

/// Read the typed layout rows without consulting any other member of the companion.
fn decode_layouts(value: Value) -> Result<Vec<LayoutWitness>, String> {
    let Value::List(layouts) = value else {
        return Err("invalid checked namespace layout inventory".into());
    };
    layouts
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
        .collect()
}

/// Authenticate the checked canonical locator roster before it can steer dependency rebinding.
fn decode_call_targets(rows: Vec<Value>) -> Result<Arc<[CanonicalSymbolId]>, String> {
    let mut previous = Vec::with_capacity(rows.len());
    for row in rows {
        let token = text_value(row)?;
        let identity = decode_checked_declaration_identity(&token)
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

    use internal_models_bindings::{complete_view, mapped_bytes};

    use super::{NamespaceLayoutRecord, NamespacePlanningProjection, PlanFrameWitness, encode_namespace_layouts};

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
            NamespacePlanningProjection {
                declarations: b"exact declaration range".to_vec(),
                ..NamespacePlanningProjection::default()
            },
        )?;
        let backing = mapped_bytes(&encoded)?;
        let mapped = complete_view(&backing).ok_or("missing namespace test mapping")?;
        let decoded = NamespaceLayoutRecord::open(&mapped, &namespace).map_err(|error| error.to_string())?;
        assert!(NamespaceLayoutRecord::open(&mapped, &"bc".repeat(32)).is_err());
        assert_eq!(decoded.frames()?.as_ref(), std::slice::from_ref(&frame));
        assert!(decoded.layouts()?.is_empty());
        assert_eq!(decoded.declarations()?.0.as_bytes(), b"exact declaration range");
        frame.positions.pop();
        assert!(
            encode_namespace_layouts(
                namespace,
                Vec::new(),
                &[frame],
                BTreeSet::new(),
                Vec::new(),
                NamespacePlanningProjection::default(),
            )
            .is_err()
        );
        Ok(())
    }
}
