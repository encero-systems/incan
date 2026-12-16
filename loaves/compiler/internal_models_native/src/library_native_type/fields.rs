//! Checked field layouts, enum payloads, and generic ownership rules of a native type.

use incan_lang::interop::metadata::{
    RustAssociatedTypeRequirement, RustExpandedDeriveTrait, RustFieldInfo, RustMutableReferenceCandidate,
    RustMutableReferenceTypeParam, RustPayloadCarrier, RustSizeEvidence, RustTypeMetadataCompleteness, RustVariantInfo,
};
use internal_models_bindings::Value;

use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_trait_implementation::{associated, open_option, option, read_associated, strings, texts};

use super::shapes;

pub(super) const SIZE: &str = "option<tuple<option<boolean>,option<string>>>";
pub(super) const COMPLETENESS: &str = "tuple<u8,list<string>>";
pub(super) const DERIVES: &str = "list<tuple<string,list<tuple<string,string>>>>";
pub(super) const REFERENCES: &str =
    "list<tuple<string,list<string>,list<tuple<list<string>,list<tuple<string,string,string>>,boolean>>,list<u32>>>";

/// Require the declared tuple width before delegating the fields to the native consumer.
pub(super) fn tuple<const N: usize>(value: Value) -> Result<[Value; N], String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid native type signature tuple".into());
    };
    fields
        .try_into()
        .map_err(|_| "invalid native type signature field count".into())
}

/// Move the list's typed members into the reader without making an intermediate copy.
pub(super) fn list<T>(value: Value, read: impl FnMut(Value) -> Result<T, String>) -> Result<Vec<T>, String> {
    let Value::List(items) = value else {
        return Err("invalid native type signature list".into());
    };
    items.into_iter().map(read).collect()
}

/// Preserve optional source spellings without confusing omission with an empty name.
pub(super) fn optional_text(value: Option<&str>) -> Value {
    option(value.map(|value| Value::Text(value.to_owned())))
}

/// Read one optional spelling from its own typed field.
pub(super) fn read_optional_text(value: Value) -> Result<Option<String>, String> {
    match open_option(value)? {
        None => Ok(None),
        Some(Value::Text(text)) => Ok(Some(text)),
        _ => Err("invalid native type signature text".into()),
    }
}

/// Encode optional declaration-order defaults without assigning a default to required parameters.
pub(super) fn defaults(items: &[Option<String>]) -> Value {
    Value::List(items.iter().map(|value| optional_text(value.as_deref())).collect())
}

/// Encode Rustc's closed answer or a distinct dependent layout obligation.
pub(super) fn size(evidence: Option<&RustSizeEvidence>) -> Value {
    option(evidence.map(|evidence| match evidence {
        RustSizeEvidence::Known(value) => Value::Tuple(vec![option(Some(Value::Boolean(*value))), Value::NoneValue]),
        RustSizeEvidence::Requires(path) => Value::Tuple(vec![Value::NoneValue, optional_text(Some(path))]),
    }))
}

/// Restore sizedness only after exactly one proof alternative has been selected.
pub(super) fn read_size(value: Value) -> Result<Option<RustSizeEvidence>, String> {
    open_option(value)?
        .map(|value| {
            let [known, required] = tuple(value)?;
            match (open_option(known)?, open_option(required)?) {
                (Some(Value::Boolean(value)), None) => Ok(RustSizeEvidence::Known(value)),
                (None, Some(Value::Text(path))) => Ok(RustSizeEvidence::Requires(path)),
                _ => Err("invalid native sizedness proof".into()),
            }
        })
        .transpose()
}

/// Authority to read or construct a checked native type and the private fields of its layout.
pub(super) fn completeness(proof: &RustTypeMetadataCompleteness) -> Value {
    use RustTypeMetadataCompleteness as Proof;
    let (tag, private) = match proof {
        Proof::Complete => (0, &[][..]),
        Proof::FieldsAndVariantsOnly => (1, &[][..]),
        Proof::CompleteWithoutConstruction => (2, &[][..]),
        Proof::CompleteWithPrivateFields(names) => (3, names.as_slice()),
    };
    Value::Tuple(vec![unsigned(tag), texts(private)])
}

/// Recover exactly the authority supplied by the Rust declaration.
pub(super) fn read_completeness(value: Value) -> Result<RustTypeMetadataCompleteness, String> {
    use RustTypeMetadataCompleteness as Proof;
    let [tag, private] = tuple(value)?;
    let private = strings(private)?;
    Ok(match (decode_unsigned(tag)?, private.is_empty()) {
        (0, true) => Proof::Complete,
        (1, true) => Proof::FieldsAndVariantsOnly,
        (2, true) => Proof::CompleteWithoutConstruction,
        (3, _) => Proof::CompleteWithPrivateFields(private),
        _ => return Err("invalid native type completeness proof".into()),
    })
}

/// Keep each Rust field's display and checked structured type independently available.
pub(super) fn field(field: &RustFieldInfo) -> Value {
    Value::Tuple(vec![
        Value::Text(field.name.clone()),
        Value::Text(field.type_display.clone()),
        shapes::encode(&field.type_shape),
    ])
}

/// Restore the checked shape of one field in the declaration's layout.
pub(super) fn read_field(value: Value) -> Result<RustFieldInfo, String> {
    let [Value::Text(name), Value::Text(type_display), shape] = tuple(value)? else {
        return Err("invalid native type field".into());
    };
    Ok(RustFieldInfo {
        name,
        type_display,
        type_shape: shapes::decode(shape)?,
    })
}

/// Retain enum payloads, their exact Rust displays and named or positional storage.
pub(super) fn variant(variant: &RustVariantInfo) -> Value {
    Value::Tuple(vec![
        Value::Text(variant.name.clone()),
        Value::List(variant.fields.iter().map(shapes::encode).collect()),
        texts(&variant.field_type_displays),
        texts(&variant.field_names),
        Value::List(
            variant
                .field_carriers
                .iter()
                .map(|carrier| unsigned(u64::from(*carrier == RustPayloadCarrier::Boxed)))
                .collect(),
        ),
    ])
}

/// Restore the variant without inventing fields for a unit or tuple variant.
pub(super) fn read_variant(value: Value) -> Result<RustVariantInfo, String> {
    let [Value::Text(name), fields, displays, names, carriers] = tuple(value)? else {
        return Err("invalid native enum variant".into());
    };
    let field_carriers = list(carriers, |carrier| match decode_unsigned(carrier)? {
        0 => Ok(RustPayloadCarrier::Direct),
        1 => Ok(RustPayloadCarrier::Boxed),
        _ => Err("invalid native enum payload carrier".into()),
    })?;
    Ok(RustVariantInfo {
        name,
        fields: list(fields, shapes::decode)?,
        field_type_displays: strings(displays)?,
        field_names: strings(names)?,
        field_carriers,
    })
}

/// Retain traits actually emitted by the selected derive expansion.
pub(super) fn derive(value: &RustExpandedDeriveTrait) -> Value {
    Value::Tuple(vec![
        Value::Text(value.path.clone()),
        associated(&value.associated_type_bindings),
    ])
}

/// Restore the expansion's observed trait and checked associated values.
pub(super) fn read_derive(value: Value) -> Result<RustExpandedDeriveTrait, String> {
    let [Value::Text(path), bindings] = tuple(value)? else {
        return Err("invalid native derive trait".into());
    };
    Ok(RustExpandedDeriveTrait {
        path,
        associated_type_bindings: read_associated(bindings)?,
    })
}

/// Preserve the owner bounds and candidate predicates for a native mutable-reference parameter.
pub(super) fn reference(parameter: &RustMutableReferenceTypeParam) -> Value {
    let candidates = parameter.mutable_reference_candidates.iter().map(|candidate| {
        let bindings = candidate.required_associated_type_bindings.iter().map(|binding| {
            Value::Tuple(vec![
                Value::Text(binding.trait_path.clone()),
                Value::Text(binding.name.clone()),
                Value::Text(binding.value_path.clone()),
            ])
        });
        Value::Tuple(vec![
            texts(&candidate.required_traits),
            Value::List(bindings.collect()),
            Value::Boolean(candidate.fallback_is_complete),
        ])
    });
    let arities = parameter
        .tuple_composition_arities
        .iter()
        .map(|arity| unsigned(*arity as u64));
    Value::Tuple(vec![
        Value::Text(parameter.type_param.clone()),
        texts(&parameter.direct_trait_bounds),
        Value::List(candidates.collect()),
        Value::List(arities.collect()),
    ])
}

/// Restore the selected candidate predicates without inferring trait-solver completeness.
pub(super) fn read_reference(value: Value) -> Result<RustMutableReferenceTypeParam, String> {
    let [Value::Text(type_param), direct, candidates, arities] = tuple(value)? else {
        return Err("invalid native mutable-reference parameter".into());
    };
    let mutable_reference_candidates = list(candidates, |value| {
        let [required_traits, bindings, Value::Boolean(fallback_is_complete)] = tuple(value)? else {
            return Err("invalid native mutable-reference candidate".into());
        };
        let required_associated_type_bindings = list(bindings, |value| {
            let [Value::Text(trait_path), Value::Text(name), Value::Text(value_path)] = tuple(value)? else {
                return Err("invalid native associated-type requirement".into());
            };
            Ok(RustAssociatedTypeRequirement {
                trait_path,
                name,
                value_path,
            })
        })?;
        Ok(RustMutableReferenceCandidate {
            required_traits: strings(required_traits)?,
            required_associated_type_bindings,
            fallback_is_complete,
        })
    })?;
    Ok(RustMutableReferenceTypeParam {
        type_param,
        direct_trait_bounds: strings(direct)?,
        mutable_reference_candidates,
        tuple_composition_arities: list(arities, |value| {
            usize::try_from(decode_unsigned(value)?).map_err(|error| error.to_string())
        })?,
    })
}
