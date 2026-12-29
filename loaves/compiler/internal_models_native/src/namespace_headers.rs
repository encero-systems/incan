//! The small admission record beside one checked namespace frame (DD-0015 §9): what checking and lowering admit an
//! unchanged namespace by, without reading its interface or Body IR.

use crate::checker_record_models::GraphNamespaceView;
use crate::checker_record_models::SettledCallRead;
use crate::checker_records::decode_owned_namespace_view;
use crate::crumb_rows::{ModelField, decode_rows, model_description, required_value};
use crate::graph_crumb_fields::{MAX_GRAPH_RECORD_BYTES, encode_graph_row, items, text};
use crate::settled_call_reads::{call_read_values, decoded_call_reads};
use internal_models_bindings::{Description, Value};

const OLD_SELECTOR: &[u8] = b"grnmh1\x00";
const SELECTOR: &[u8] = b"grnmh2\x00";
const STORAGE_SELECTOR: &[u8] = b"grnmh3\x00";
/// A header whose package roots name rows of its package path table in place of their spans.
const PATHS_SELECTOR: &[u8] = b"grnmh4\x00";
const ENTRY_SELECTOR: &[u8] = b"grnmh5\x00";
const MAX_PROOF_BYTES: usize = 65_536;
/// The most package roots a header lists. Its lowering witnesses, one per body, are bounded by the record's bytes.
const MAX_ENTRIES: usize = 4096;

/// One checked namespace's admission facts: its module, the compiler's identity proof (module name and path bound to
/// the interface it names), the Body IR owner-to-lowering-witness pairs, the package roots its checker selected and
/// the settled call reads it consumed.
#[derive(Clone, PartialEq, Eq)]
pub struct NamespaceHeaderValue {
    /// Presence of checked entry-literal evidence, explicit for predecessor headers.
    pub entry_exit_status_known: bool,
    /// Out-of-range literal returned by the module-level main; only selection as a process entry consumes it.
    pub invalid_exit_status: Option<i64>,
    pub module: String,
    pub identity_proof: Vec<u8>,
    pub lowering_inputs: Vec<Vec<String>>,
    pub package_roots: Vec<String>,
    pub call_reads: Vec<SettledCallRead>,
    pub stored_callable_evidence: Vec<u8>,
    /// The namespace's package path table, one encoded path per row; empty in a predecessor's header.
    pub package_paths: Vec<Vec<u8>>,
}
crate::incan_debug::incan_debug!(NamespaceHeaderValue {
    entry_exit_status_known,
    invalid_exit_status,
    module,
    identity_proof,
    lowering_inputs,
    package_roots,
    call_reads,
    stored_callable_evidence,
    package_paths
});

/// Describe the header and the diagnostics that can be delivered without opening the checked namespace frame.
fn description(version: u8) -> Description {
    let mut fields = vec![
        ModelField::new(b"calls_", "call_reads", "list<tuple<string,string,string>>"),
        ModelField::new(b"inputs", "lowering_inputs", "list<string>"),
        ModelField::new(b"module", "module", "string"),
        ModelField::new(b"roots_", "package_roots", "list<string>"),
    ];
    if version >= 4 {
        fields.insert(3, ModelField::new(b"paths_", "package_paths", "list<binary>"));
    }
    if version >= 3 {
        fields.push(ModelField::new(b"stores", "stored_callable_evidence", "binary"));
    }
    if version >= 2 {
        fields.push(ModelField::new(b"warn__", "warnings", "binary"));
    }
    if version >= 5 {
        fields.push(ModelField::new(b"xexit_", "invalid_exit_status", "option<i64>"));
    }
    fields.push(ModelField::new(b"zproof", "identity_proof", "binary"));
    let (selector, path) = if version >= 5 {
        (ENTRY_SELECTOR, "incan.checker-graph-namespace-header/6/entry-status")
    } else if version >= 4 {
        (PATHS_SELECTOR, "incan.checker-graph-namespace-header/6/package-paths")
    } else if version >= 3 {
        (
            STORAGE_SELECTOR,
            "incan.checker-graph-namespace-header/6/stored-callables",
        )
    } else if version == 2 {
        (SELECTOR, "incan.checker-graph-namespace-header/6/warnings")
    } else {
        (OLD_SELECTOR, "incan.checker-graph-namespace-header/1")
    };
    model_description(selector, path, &fields)
}

/// Refuse what a namespace record would refuse: an empty module or proof, witness pairs out of owner order, and
/// package roots that are not strictly ascending.
fn validate(value: &NamespaceHeaderValue) -> Result<(), String> {
    if value.module.is_empty()
        || value.identity_proof.is_empty()
        || value.identity_proof.len() > MAX_PROOF_BYTES
        || value.package_roots.len() > MAX_ENTRIES
        || value.package_paths.len() > MAX_ENTRIES
        || value.package_paths.iter().any(Vec::is_empty)
    {
        return Err("invalid checked namespace header".into());
    }
    let mut previous = "";
    for input in &value.lowering_inputs {
        let [owner, witness] = input.as_slice() else {
            return Err("checked namespace header witness has the wrong field count".into());
        };
        if owner.is_empty() || witness.is_empty() || owner.as_str() <= previous {
            return Err("checked namespace header witnesses are not in owner order".into());
        }
        previous = owner;
    }
    let mut previous = "";
    for root in &value.package_roots {
        if root.as_str() <= previous {
            return Err("checked namespace header package roots are not ascending".into());
        }
        previous = root;
    }
    Ok(())
}

/// Encode one namespace header as one Crumb row.
pub fn encode_namespace_header(value: &NamespaceHeaderValue) -> Result<Vec<u8>, String> {
    encode_header(value, &[])
}

/// Publish the same admission row as the namespace, keeping its optional wire-version diagnostic field opaque.
fn encode_header(value: &NamespaceHeaderValue, warnings: &[u8]) -> Result<Vec<u8>, String> {
    validate(value)?;
    let inputs = value
        .lowering_inputs
        .iter()
        .flatten()
        .cloned()
        .map(Value::Text)
        .collect();
    let calls = call_read_values(&value.call_reads).map_err(|fault| format!("{fault:?}"))?;
    let mut fields = vec![
        required_value(b"calls_", Value::List(calls)),
        required_value(b"inputs", Value::List(inputs)),
        required_value(b"module", Value::Text(value.module.clone())),
        required_value(
            b"roots_",
            Value::List(value.package_roots.iter().cloned().map(Value::Text).collect()),
        ),
    ];
    let (selector, version) = if value.entry_exit_status_known {
        let paths = value.package_paths.iter().cloned().map(Value::Binary).collect();
        fields.insert(3, required_value(b"paths_", Value::List(paths)));
        fields.push(required_value(
            b"stores",
            Value::Binary(value.stored_callable_evidence.clone()),
        ));
        fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        fields.push(required_value(b"xexit_", encode_exit_status(value.invalid_exit_status)));
        (ENTRY_SELECTOR, 5)
    } else if !value.package_paths.is_empty() {
        let paths = value.package_paths.iter().cloned().map(Value::Binary).collect();
        fields.insert(3, required_value(b"paths_", Value::List(paths)));
        fields.push(required_value(
            b"stores",
            Value::Binary(value.stored_callable_evidence.clone()),
        ));
        fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        (PATHS_SELECTOR, 4)
    } else if !value.stored_callable_evidence.is_empty() {
        fields.push(required_value(
            b"stores",
            Value::Binary(value.stored_callable_evidence.clone()),
        ));
        fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        (STORAGE_SELECTOR, 3)
    } else if warnings.is_empty() {
        (OLD_SELECTOR, 1)
    } else {
        fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        (SELECTOR, 2)
    };
    fields.push(required_value(b"zproof", Value::Binary(value.identity_proof.clone())));
    encode_graph_row(selector, &description(version), fields)
}

/// Decode and validate one namespace header.
pub fn decode_namespace_header(encoded: &[u8]) -> Result<NamespaceHeaderValue, String> {
    decode_namespace_header_with_warnings(encoded).map(|(header, _)| header)
}

/// Read the exact admission row and its compiler warning bytes from a single authenticated envelope.
pub fn decode_namespace_header_with_warnings(encoded: &[u8]) -> Result<(NamespaceHeaderValue, Vec<u8>), String> {
    let [row]: [_; 1] = decode_rows(
        encoded,
        &vec![
            description(5),
            description(4),
            description(3),
            description(2),
            description(1),
        ],
        MAX_GRAPH_RECORD_BYTES,
    )?
    .try_into()
    .map_err(|_| "checked namespace header has the wrong row count".to_owned())?;
    let Value::Record(mut fields) = row.value else {
        return Err("checked namespace header is not a record".into());
    };
    let entry_exit_status_known = row.key.as_slice() == ENTRY_SELECTOR;
    let invalid_exit_status = if entry_exit_status_known {
        let position = fields
            .len()
            .checked_sub(2)
            .ok_or("invalid namespace header exit field")?;
        decode_exit_status(&fields.remove(position).value)?
    } else {
        None
    };
    let has_paths = row.key.as_slice() == PATHS_SELECTOR || entry_exit_status_known;
    let package_paths = if has_paths && fields.len() == 8 {
        let paths = items(&fields.remove(3).value)?
            .iter()
            .map(|value| match value {
                Value::Binary(path) => Ok(path.clone()),
                _ => Err("checked namespace header has an invalid package path".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if paths.is_empty() && !entry_exit_status_known {
            return Err("checked namespace header has an empty package path table".into());
        }
        paths
    } else {
        Vec::new()
    };

    let stored_callable_evidence = if (has_paths || row.key.as_slice() == STORAGE_SELECTOR) && fields.len() == 7 {
        match fields.remove(4).value {
            Value::Binary(evidence) if has_paths || !evidence.is_empty() => evidence,
            _ => return Err("checked namespace header has no stored callable evidence".into()),
        }
    } else {
        Vec::new()
    };
    let warnings = match row.key.as_slice() {
        STORAGE_SELECTOR | PATHS_SELECTOR | ENTRY_SELECTOR if fields.len() == 6 => match fields.remove(4).value {
            Value::Binary(warnings) => warnings,
            _ => return Err("checked namespace header has invalid warnings".into()),
        },
        SELECTOR if fields.len() == 6 => match fields.remove(4).value {
            Value::Binary(warnings) if !warnings.is_empty() => warnings,
            _ => return Err("checked namespace header has no warning value".into()),
        },
        OLD_SELECTOR => Vec::new(),
        _ => return Err("invalid checked namespace header row".into()),
    };
    let [calls, inputs, module, roots, proof]: [_; 5] = fields
        .try_into()
        .map_err(|_| "checked namespace header has the wrong field count".to_owned())?;
    let flattened = items(&inputs.value)?.iter().map(text).collect::<Result<Vec<_>, _>>()?;
    if flattened.len() % 2 != 0 {
        return Err("checked namespace header witness has the wrong field count".into());
    }
    let Value::Binary(identity_proof) = proof.value else {
        return Err("checked namespace header has no binary identity proof".into());
    };
    let value = NamespaceHeaderValue {
        entry_exit_status_known,
        invalid_exit_status,
        module: text(&module.value)?,
        identity_proof,
        lowering_inputs: flattened.chunks_exact(2).map(<[String]>::to_vec).collect(),
        package_roots: items(&roots.value)?.iter().map(text).collect::<Result<Vec<_>, _>>()?,
        call_reads: decoded_call_reads(&calls.value).map_err(|fault| format!("{fault:?}"))?,
        stored_callable_evidence,
        package_paths,
    };
    validate(&value)?;
    Ok((value, warnings))
}

/// The header of one complete namespace record: the same facts, without its interface and Body IR. Only a current
/// record (known call reads and a compiler identity proof) has a header; an older one is admitted from its frame.
pub fn namespace_header_of(record: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let view = decode_owned_namespace_view(record).map_err(|fault| format!("{fault:?}"))?;
    Ok(header_from_view(view)?.0)
}

/// Project canonical provider roots and, when available, the admission header and positioned interface.
pub fn namespace_admission_records(record: &[u8]) -> Result<(Vec<String>, Option<(Vec<u8>, Vec<u8>)>), String> {
    let view = decode_owned_namespace_view(record).map_err(|fault| format!("{fault:?}"))?;
    let interface = view.interface.clone();
    let (header, package_roots) = header_from_view(view)?;
    Ok((
        package_roots,
        header.map(|header| (header, interface.0.as_bytes().to_vec())),
    ))
}

/// Project the header without materializing either producer payload and return the decoded roots to their caller.
fn header_from_view(view: GraphNamespaceView) -> Result<(Option<Vec<u8>>, Vec<String>), String> {
    if !view.call_reads_known || view.identity_proof.is_empty() {
        return Ok((None, view.package_roots));
    }
    let warnings = view.warnings.as_ref().map_or(&[][..], |bytes| bytes.0.as_bytes());
    let header = NamespaceHeaderValue {
        entry_exit_status_known: view.entry_exit_status_known,
        invalid_exit_status: view.invalid_exit_status,
        module: view.module,
        identity_proof: view.identity_proof,
        lowering_inputs: view.lowering_inputs,
        package_roots: view.package_roots,
        call_reads: view.call_reads,
        stored_callable_evidence: view.stored_callable_evidence,
        package_paths: view.package_paths,
    };
    let encoded = encode_header(&header, warnings)?;
    Ok((Some(encoded), header.package_roots))
}

/// Encode the optional invalid integer in both namespace envelopes without changing its bits.
pub(crate) fn encode_exit_status(value: Option<i64>) -> Value {
    value.map_or(Value::NoneValue, |value| {
        Value::Some(vec![crate::graph_crumb_fields::integer(value)])
    })
}

/// Read exactly one signed integer or its explicit absence from the authenticated namespace row.
pub(crate) fn decode_exit_status(value: &Value) -> Result<Option<i64>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(values) => match values.as_slice() {
            [value] => crate::graph_crumb_fields::number(value).map(Some),
            _ => Err("invalid namespace entry status option".into()),
        },
        _ => Err("invalid namespace entry status fact".into()),
    }
}
