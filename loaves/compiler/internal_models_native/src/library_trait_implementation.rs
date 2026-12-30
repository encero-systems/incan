//! Crumb storage for a resolved Rust trait implementation's checked template.

use std::sync::LazyLock;

use incan_lang::interop::metadata::{
    RustAssociatedTypeBinding, RustImplPredicateEvidence, RustImplTemplate, RustNativePredicate,
    RustNativePredicateRequirement, RustTraitBound,
};
use internal_models_bindings::{Description, IntegerValue, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_fact_values::Metadata;

/// The predecessor identity for a Rust implementation's source spellings.
pub const LEGACY_SPELLING_SUFFIX: &str = "#spelling:";
/// An implementation alias that addresses the typed spelling substitutions.
pub const TYPED_SPELLING_SUFFIX: &str = "#spelling-2:";

const ROOT: &[u8] = b"libimp\0";
const ASSOCIATED: &[u8] = b"assoc_";
const BOUNDS: &[u8] = b"bounds";
const CONSTS: &[u8] = b"consts";
const EVIDENCE: &[u8] = b"eviden";
const MUTABLE: &[u8] = b"mutref";
const PATH: &[u8] = b"path__";
const SELF_TYPE: &[u8] = b"self__";
const ARGUMENTS: &[u8] = b"tyargs";
const PARAMETERS: &[u8] = b"typarm";
const SPELLING: &[u8] = b"libspl\0";
const REPLACEMENTS: &[u8] = b"replce";
pub(crate) const BOUND_LAYOUT: &str = "list<tuple<string,string,list<string>,list<tuple<string,string>>>>";

pub(crate) static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.rust-implementation-template/1",
        &[
            ModelField::new(ASSOCIATED, "associated_type_bindings", "list<tuple<string,string>>"),
            ModelField::new(BOUNDS, "bounds", BOUND_LAYOUT),
            ModelField::new(CONSTS, "const_parameters", "list<string>"),
            ModelField::new(
                EVIDENCE,
                "predicate_evidence",
                concat!(
                    "option<tuple<list<string>,",
                    "list<tuple<string,option<boolean>,option<tuple<option<tuple<string,string>>,option<boolean>>>>>,",
                    "option<string>,option<list<string>>,boolean>>",
                ),
            ),
            ModelField::new(MUTABLE, "mutable_reference", "boolean"),
            ModelField::new(PATH, "trait_path", "string"),
            ModelField::new(SELF_TYPE, "self_type", "string"),
            ModelField::new(ARGUMENTS, "type_arguments", "list<string>"),
            ModelField::new(PARAMETERS, "type_parameters", "list<string>"),
        ],
    )
});

static SPELLING_DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SPELLING,
        "compiler.library.rust-implementation-spelling/1",
        &[ModelField::new(REPLACEMENTS, "text_slots", "list<tuple<u32,string>>")],
    )
});

/// Write an implementation alias's ordered text replacements under its own checked model.
pub fn encode_spellings(changes: Vec<(u32, String)>) -> Result<Vec<u8>, String> {
    let values = changes
        .into_iter()
        .map(|(slot, text)| {
            Value::Tuple(vec![
                Value::Integer(IntegerValue::Unsigned(u128::from(slot))),
                Value::Text(text),
            ])
        })
        .collect();
    encode_graph_row(
        SPELLING,
        &SPELLING_DESCRIPTION,
        vec![required_value(REPLACEMENTS, Value::List(values))],
    )
}

/// Read only the typed alias chosen by the versioned implementation reference.
pub fn decode_spellings(bytes: &[u8]) -> Result<Vec<(u32, String)>, String> {
    let mut fields = decode_graph_row(bytes, SPELLING, &SPELLING_DESCRIPTION, 1)?;
    let Some(Value::List(values)) = fields.pop().map(|field| field.value) else {
        return Err("invalid Rust implementation spelling list".into());
    };
    values
        .into_iter()
        .map(|value| {
            let [Value::Integer(IntegerValue::Unsigned(slot)), Value::Text(spelling)] = tuple(value)? else {
                return Err("invalid Rust implementation spelling slot".into());
            };
            let slot = u32::try_from(slot).map_err(|error| error.to_string())?;
            Ok((slot, spelling))
        })
        .collect()
}

/// Store one checked implementation independent of its declaration key or consumers.
pub fn encode(template: &RustImplTemplate) -> Result<Vec<u8>, String> {
    encode_graph_row(ROOT, &DESCRIPTION, template_fields(template))
}

/// Project a template once for either its declaration row or a metadata-only owner's nested typed record.
pub(crate) fn template_fields(template: &RustImplTemplate) -> Vec<internal_models_bindings::ValueField> {
    vec![
        required_value(ASSOCIATED, associated(&template.associated_type_bindings)),
        required_value(BOUNDS, encode_bounds(&template.bounds)),
        required_value(CONSTS, texts(&template.const_params)),
        required_value(EVIDENCE, option(template.predicate_evidence.as_ref().map(evidence))),
        required_value(MUTABLE, Value::Boolean(template.mutable_reference)),
        required_value(PATH, text(&template.path)),
        required_value(SELF_TYPE, text(&template.self_type)),
        required_value(ARGUMENTS, texts(&template.type_arguments)),
        required_value(PARAMETERS, texts(&template.type_params)),
    ]
}

/// Reopen the selected typed implementation for spelling projection; earlier metadata cells have no reader.
pub fn read_metadata(bytes: Vec<u8>) -> Result<Metadata, String> {
    crate::library_fact_values::project(&decode(&bytes)?)
}

/// Interpret one typed template while keeping its declaration identity outside its signature.
fn decode(bytes: &[u8]) -> Result<RustImplTemplate, String> {
    restore_fields(decode_graph_row(bytes, ROOT, &DESCRIPTION, 9)?)
}

/// Restore the same complete template from a declaration or an admitted nested metadata record.
pub(crate) fn restore_fields(fields: Vec<internal_models_bindings::ValueField>) -> Result<RustImplTemplate, String> {
    let fields = fields.into_iter().map(|field| field.value).collect::<Vec<_>>();
    let Ok(
        [
            associated,
            Value::List(bounds),
            const_params,
            evidence,
            Value::Boolean(mutable_reference),
            Value::Text(path),
            Value::Text(self_type),
            type_arguments,
            type_params,
        ],
    ) = <[Value; 9]>::try_from(fields)
    else {
        return Err("invalid Rust implementation template fields".into());
    };
    Ok(RustImplTemplate {
        definition: None,
        path,
        mutable_reference,
        self_type,
        const_params: strings(const_params)?,
        type_params: strings(type_params)?,
        type_arguments: strings(type_arguments)?,
        bounds: bounds.into_iter().map(read_bound).collect::<Result<Vec<_>, _>>()?,
        predicate_evidence: open_option(evidence)?.map(read_evidence).transpose()?,
        associated_type_bindings: read_associated(associated)?,
    })
}

/// Retain the native resolution proof, including unknown closed predicates and absent region templates.
fn evidence(evidence: &RustImplPredicateEvidence) -> Value {
    Value::Tuple(vec![
        texts(&evidence.static_types),
        Value::List(evidence.native_predicates.iter().map(predicate).collect()),
        option(evidence.native_reference.as_deref().map(text)),
        option(evidence.self_regions.as_deref().map(texts)),
        Value::Boolean(evidence.complete),
    ])
}

/// Project the closed alternatives of a native predicate without putting their spellings in storage.
fn predicate(predicate: &RustNativePredicate) -> Value {
    let requirements = predicate.requirement.as_ref().map(|requirement| {
        let fields = match requirement {
            RustNativePredicateRequirement::RegionOutlives { longer, shorter } => vec![
                option(Some(Value::Tuple(vec![text(longer), text(shorter)]))),
                Value::NoneValue,
            ],
            RustNativePredicateRequirement::ReferenceOwnership { mutable } => {
                vec![Value::NoneValue, option(Some(Value::Boolean(*mutable)))]
            }
        };
        Value::Tuple(fields)
    });
    Value::Tuple(vec![
        text(&predicate.clause),
        option(predicate.satisfied.map(Value::Boolean)),
        option(requirements),
    ])
}

/// Keep ordered Rust trait predicates and associated equalities in their shared signature field model.
pub(crate) fn encode_bounds(bounds: &[RustTraitBound]) -> Value {
    Value::List(
        bounds
            .iter()
            .map(|bound| {
                Value::Tuple(vec![
                    text(&bound.self_type),
                    text(&bound.path),
                    texts(&bound.type_arguments),
                    associated(&bound.associated_type_bindings),
                ])
            })
            .collect(),
    )
}

/// Restore the checked arguments and associated equalities of one implementation bound.
pub(crate) fn read_bound(value: Value) -> Result<RustTraitBound, String> {
    let [Value::Text(self_type), Value::Text(path), arguments, bindings] = tuple(value)? else {
        return Err("invalid Rust implementation bound".into());
    };
    Ok(RustTraitBound {
        self_type,
        path,
        type_arguments: strings(arguments)?,
        associated_type_bindings: read_associated(bindings)?,
    })
}

/// Read one exact proof without inventing success for a compiler-undecided clause.
fn read_evidence(value: Value) -> Result<RustImplPredicateEvidence, String> {
    let [
        static_types,
        Value::List(predicates),
        reference,
        regions,
        Value::Boolean(complete),
    ] = tuple(value)?
    else {
        return Err("invalid Rust implementation predicate evidence".into());
    };
    Ok(RustImplPredicateEvidence {
        static_types: strings(static_types)?,
        native_predicates: predicates
            .into_iter()
            .map(read_predicate)
            .collect::<Result<Vec<_>, _>>()?,
        native_reference: open_option(reference)?.map(string).transpose()?,
        self_regions: open_option(regions)?.map(strings).transpose()?,
        complete,
    })
}

/// Recover a native predicate, preserving both its yes/no answer and the separate undecided state.
fn read_predicate(value: Value) -> Result<RustNativePredicate, String> {
    let [Value::Text(clause), satisfied, requirement] = tuple(value)? else {
        return Err("invalid retained Rust predicate".into());
    };
    let satisfied = match open_option(satisfied)? {
        None => None,
        Some(Value::Boolean(known)) => Some(known),
        _ => return Err("invalid retained Rust predicate outcome".into()),
    };
    let requirement = open_option(requirement)?.map(read_requirement).transpose()?;
    Ok(RustNativePredicate {
        clause,
        satisfied,
        requirement,
    })
}

/// Select exactly one known obligation from the typed predicate operands.
fn read_requirement(value: Value) -> Result<RustNativePredicateRequirement, String> {
    match tuple(value)? {
        [regions, Value::NoneValue] => {
            let regions = open_option(regions)?.ok_or("missing native predicate regions")?;
            let [Value::Text(longer), Value::Text(shorter)] = tuple(regions)? else {
                return Err("invalid native predicate regions".into());
            };
            Ok(RustNativePredicateRequirement::RegionOutlives { longer, shorter })
        }
        [Value::NoneValue, reference] => match open_option(reference)? {
            Some(Value::Boolean(mutable)) => Ok(RustNativePredicateRequirement::ReferenceOwnership { mutable }),
            _ => Err("invalid native reference ownership".into()),
        },
        _ => Err("native predicate has conflicting operands".into()),
    }
}

/// Keep the declared order of associated names and their concrete type paths.
pub(crate) fn associated(bindings: &[RustAssociatedTypeBinding]) -> Value {
    Value::List(
        bindings
            .iter()
            .map(|binding| Value::Tuple(vec![text(&binding.name), text(&binding.value_path)]))
            .collect(),
    )
}

/// Reopen only the selected typed associated bindings.
pub(crate) fn read_associated(value: Value) -> Result<Vec<RustAssociatedTypeBinding>, String> {
    let Value::List(values) = value else {
        return Err("invalid associated type bindings".into());
    };
    values
        .into_iter()
        .map(|value| {
            let [Value::Text(name), Value::Text(value_path)] = tuple(value)? else {
                return Err("invalid associated type binding".into());
            };
            Ok(RustAssociatedTypeBinding { name, value_path })
        })
        .collect()
}

/// Preserve explicit omission apart from a present empty value.
pub(crate) fn option(value: Option<Value>) -> Value {
    value.map_or(Value::NoneValue, |value| Value::Some(vec![value]))
}

/// Read one checked optional value with its own presence.
pub(crate) fn open_option(value: Value) -> Result<Option<Value>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(values) => match <[Value; 1]>::try_from(values) {
            Ok([value]) => Ok(Some(value)),
            _ => Err("invalid Rust implementation option".into()),
        },
        _ => Err("expected Rust implementation option".into()),
    }
}

/// Require a tuple with the exact field count expected at this selected shape.
fn tuple<const N: usize>(value: Value) -> Result<[Value; N], String> {
    let Value::Tuple(values) = value else {
        return Err("invalid Rust implementation tuple".into());
    };
    values
        .try_into()
        .map_err(|_| "invalid Rust implementation tuple width".into())
}

/// Project one Rust spelling into a typed text value.
fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// Project the complete ordered spelling list without field names.
pub(crate) fn texts(values: &[String]) -> Value {
    Value::List(values.iter().map(|value| text(value)).collect())
}

/// Move the selected typed spelling into its consumer.
fn string(value: Value) -> Result<String, String> {
    match value {
        Value::Text(value) => Ok(value),
        _ => Err("invalid Rust implementation text field".into()),
    }
}

/// Move one ordered spelling list out of the selected record.
pub(crate) fn strings(value: Value) -> Result<Vec<String>, String> {
    match value {
        Value::List(values) => values.into_iter().map(string).collect(),
        _ => Err("invalid Rust implementation text list".into()),
    }
}
