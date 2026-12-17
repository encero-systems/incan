//! Retain every concrete native layout field, checked carrier type and generic instance request without deriving
//! storage or semantic identities during decoding.

use crate::plan::{EnumDeclaration, ErrorDiagnosticLayout, ModelDeclaration, ZipCarrier};
use crate::positions::WirePositions;
use crate::record_types::CheckedType;
use crate::records::wire_layout_records::{
    read_enum_declaration, read_model_declaration, read_zip_carrier, wire_enum_declaration, wire_model_declaration,
    wire_zip_carrier,
};
use crate::records::wire_layout_type_records::{
    StoredInstanceRequest, read_checked_type, read_stored_instance_request, wire_checked_type,
    wire_stored_instance_request,
};
use crate::records::wire_schema::{
    STORED_ARGUMENT_MODEL_INSTANCE_SCHEMA, STORED_ARGUMENT_MODEL_LAYOUT_SCHEMA,
    STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA, STORED_ERROR_DIAGNOSTIC_LAYOUT_SCHEMA, STORED_INSTANCE_REQUEST_SCHEMA,
    STORED_LAYOUT_CHECKED_TYPE_SCHEMA, STORED_LAYOUT_ENUM_DECLARATION_SCHEMA, STORED_LAYOUT_MODEL_DECLARATION_SCHEMA,
    STORED_LAYOUT_ZIP_CARRIER_SCHEMA,
};
use crate::types::SourceSpan;
use crate::wire::{
    Wire, boolean_value, borrowed_text, list, number, read_list, read_optional, read_wire, required, text,
    unsigned_value, wire_fields, write_wire,
};

/// The root selector of one model layout.
const MODEL_ROOT: &[u8] = b"\x9c\xff\xb7\x00\xc4\x1f\x00";
/// The root selector of a model layout with independent key presence.
const ARGUMENT_MODEL_ROOT: &[u8] = b"\x9a\xaf\x94\x7c\x62\x5c\x00";
/// The root selector of an authored error layout with a verified diagnostic implementation.
const ERROR_DIAGNOSTIC_ROOT: &[u8] = b"\x22\x1d\x9c\x0b\x7c\x9a\x00";
/// The root selector of one enum layout.
const ENUM_ROOT: &[u8] = b"\x22x[\xf6\xa0\xa6\x00";
/// The root selector of one zip carrier.
const ZIP_ROOT: &[u8] = b">i\xa6U\x16 \x00";
/// The root selector of one whole checked carrier type.
const CHECKED_LAYOUT_ROOT: &[u8] = b"\xd3\x06\xf4\xa0\x6a\xec\x00";
/// The root selector of one generic instance request.
const INSTANCE_REQUEST_ROOT: &[u8] = b"\x78\x18\xc1\xb2\x6b\x0b\x00";
/// A separate selector for the new request shape preserves ordinary instance records byte-for-byte.
const CALLABLE_DEFAULT_INSTANCE_ROOT: &[u8] = b"\xce\x30\x4c\xfd\xe4\x96\x00";

/// The request schema for projected callable argument models.
const ARGUMENT_MODEL_INSTANCE_ROOT: &[u8] = b"\x3f\x08\xe4\x48\xbd\x66\x00";

/// One specialized parameter's checked provider of omitted callable arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallableDefaultSourceRecord {
    /// Zero-based parameter slot in the instantiated generic.
    pub slot: i64,
    /// Stable source declaration identity authenticated by the lowerer that restores the request.
    pub supplier: String,
    /// Ordered closed arguments of the supplied declaration.
    pub supplier_type_arguments: Vec<CheckedType>,
    /// The declaration's slots that this specialization can omit.
    pub omitted: Vec<i64>,
    /// Semantic digest of these exact default computations.
    pub witness: String,
    /// The exported provider item, where the supplier has no local implementation frame.
    pub provider_item: Option<String>,
}

/// The checked callable shape used to specialize one argument-model binder.
pub struct ArgumentModelBindingRecord {
    /// Lexical binder in the selected generic.
    pub binder: String,
    /// Stable source declaration identity when the signature was not erased.
    pub source: Option<String>,
    /// Checked payload types, native argument facts and result.
    pub signature: CheckedType,
    /// Caller-facing source roles, in checked parameter order.
    pub roles: Vec<u64>,
    /// Authenticated documentation of the corresponding parameter.
    pub descriptions: Vec<Option<String>>,
    /// Checked model capabilities needed by this instantiation.
    pub derives: Vec<String>,
}

/// A native generic request with declaration authority for defaulted callable slots.
pub struct CallableDefaultInstanceRecord {
    /// The stable generic declaration or qualified member instance.
    pub declaration: String,
    /// Ordered closed type arguments.
    pub arguments: Vec<CheckedType>,
    /// Generic parameters that use owned callable storage.
    pub owned_callable_slots: Vec<i64>,
    /// Whether this frame executes an undecorated original.
    pub original_callable: bool,
    /// The named items and checked defaults selected for this frame.
    pub default_sources: Vec<CallableDefaultSourceRecord>,
    /// Projection evidence supplied by the checked caller.
    pub argument_models: Vec<ArgumentModelBindingRecord>,
}

/// Encode complete model inventories in their native order. Ordinary models keep their original record bytes.
pub fn encode_models(values: &[ModelDeclaration]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| {
            let layout = wire_model_declaration(value)?;
            if let Some(diagnostic) = &value.error_diagnostic {
                return encode_error_diagnostic(value, layout, diagnostic);
            }
            let Some(presence) = &value.argument_model_presence else {
                return write_wire(MODEL_ROOT, &STORED_LAYOUT_MODEL_DECLARATION_SCHEMA, layout);
            };
            if presence.len() != value.fields.len() {
                return Err("argument-model presence does not match the retained field count".into());
            }
            let presence = list(presence, |omittable| Ok(Wire::Boolean(*omittable)))?;
            write_wire(
                ARGUMENT_MODEL_ROOT,
                &STORED_ARGUMENT_MODEL_LAYOUT_SCHEMA,
                Wire::Record(vec![
                    required(b"\x93\x72\xc4\x70\xee\xad", layout),
                    required(b"\x3c\xc5\x9c\x82\x59\x64", presence),
                ]),
            )
        })
        .collect()
}

/// Restore the inventory using each model's exact layout root.
pub fn decode_models(values: &[Vec<u8>]) -> Result<Vec<ModelDeclaration>, String> {
    values
        .iter()
        .map(|value| {
            if let Ok(row) = read_wire(value, MODEL_ROOT, &STORED_LAYOUT_MODEL_DECLARATION_SCHEMA) {
                return read_model_declaration(&row, &WirePositions::preserve());
            }
            let Ok(row) = read_wire(value, ARGUMENT_MODEL_ROOT, &STORED_ARGUMENT_MODEL_LAYOUT_SCHEMA) else {
                return decode_error_diagnostic(value);
            };
            let fields = wire_fields(&row, 2)?;
            let mut layout = read_model_declaration(&fields[1].value, &WirePositions::preserve())?;
            let presence = read_list(&fields[0].value, boolean_value)?;
            if presence.len() != layout.fields.len() {
                return Err("argument-model presence does not match the retained field count".into());
            }
            layout.argument_model_presence = Some(presence);
            Ok(layout)
        })
        .collect()
}

/// Store the message frame and selected slots on an error-case wrapper, beside the ordinary layout description.
fn encode_error_diagnostic(
    model: &ModelDeclaration,
    layout: Wire,
    diagnostic: &ErrorDiagnosticLayout,
) -> Result<Vec<u8>, String> {
    validate_error_diagnostic(model, diagnostic)?;
    let upstream = list(&diagnostic.upstream_fields, |slot| Ok(Wire::integer(*slot)))?;
    write_wire(
        ERROR_DIAGNOSTIC_ROOT,
        &STORED_ERROR_DIAGNOSTIC_LAYOUT_SCHEMA,
        Wire::Record(vec![
            required(b"\x93\x72\xc4\x70\xee\xad", layout),
            required(b"\xab\x53\x0a\x13\xe4\x59", Wire::Text(diagnostic.message.clone())),
            required(b"\xf1\x38\x17\xdd\x0e\x5c", upstream),
        ]),
    )
}

/// Reopen an authored error layout and check every selected slot before handing it to native emission.
fn decode_error_diagnostic(value: &[u8]) -> Result<ModelDeclaration, String> {
    let row = read_wire(value, ERROR_DIAGNOSTIC_ROOT, &STORED_ERROR_DIAGNOSTIC_LAYOUT_SCHEMA)?;
    let fields = wire_fields(&row, 3)?;
    let mut model = read_model_declaration(&fields[0].value, &WirePositions::preserve())?;
    let diagnostic = ErrorDiagnosticLayout {
        message: text(&fields[1].value)?,
        upstream_fields: read_list(&fields[2].value, number)?,
    };
    validate_error_diagnostic(&model, &diagnostic)?;
    model.error_diagnostic = Some(diagnostic);
    Ok(model)
}

/// An error wrapper can only name its own unique storage slots and a concrete message frame.
fn validate_error_diagnostic(model: &ModelDeclaration, diagnostic: &ErrorDiagnosticLayout) -> Result<(), String> {
    if model.argument_model_presence.is_some()
        || !model.library_item.is_empty()
        || diagnostic.message.is_empty()
        || diagnostic.upstream_fields.iter().enumerate().any(|(index, slot)| {
            usize::try_from(*slot).map_or(true, |slot| slot >= model.fields.len())
                || diagnostic.upstream_fields[..index].contains(slot)
        })
    {
        return Err("invalid authored error diagnostic layout".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ArgumentModelBindingRecord, CallableDefaultInstanceRecord, MODEL_ROOT, STORED_LAYOUT_MODEL_DECLARATION_SCHEMA,
        decode_callable_default_instance, decode_models, encode_callable_default_instance, encode_models, read_wire,
    };
    use crate::record_types::{
        CheckedCallableParam, CheckedCallableParamKind, CheckedInputAccess, CheckedPrimitiveType, CheckedType,
    };
    use crate::{ErrorDiagnosticLayout, ModelDeclaration, Parameter, PlanType, source_span};

    /// A projected field's key presence round-trips independently of the ordinary model layout.
    #[test]
    fn argument_model_layout_round_trips_presence() -> Result<(), String> {
        let span = source_span("test.incn", 1, 0);
        let mut model = ModelDeclaration::new(
            "Arguments".to_owned(),
            false,
            vec![Parameter {
                name: "value".to_owned(),
                ty: PlanType::Int,
                span: span.clone(),
            }],
            vec![true],
            Vec::new(),
            span,
        );
        let ordinary = encode_models(std::slice::from_ref(&model))?;
        let ordinary_row = ordinary.first().ok_or("missing ordinary model")?;
        read_wire(ordinary_row, MODEL_ROOT, &STORED_LAYOUT_MODEL_DECLARATION_SCHEMA)?;
        assert_eq!(decode_models(&ordinary)?, [model.clone()]);

        model.error_diagnostic = Some(ErrorDiagnosticLayout {
            message: "case_message".into(),
            upstream_fields: vec![0],
        });
        let error = encode_models(std::slice::from_ref(&model))?;
        assert_eq!(decode_models(&error)?, [model.clone()]);
        model.error_diagnostic = None;
        assert_eq!(encode_models(std::slice::from_ref(&model))?, ordinary);

        model.argument_model_presence = Some(vec![false]);
        let projected = encode_models(std::slice::from_ref(&model))?;
        assert_eq!(decode_models(&projected)?, [model.clone()]);

        model.fields.clear();
        model.field_public.clear();
        model.argument_model_presence = Some(Vec::new());
        let empty_projection = encode_models(std::slice::from_ref(&model))?;
        assert_eq!(decode_models(&empty_projection)?, [model]);
        Ok(())
    }

    /// The stored specialization keeps its checked caller roles and authenticated descriptions.
    #[test]
    fn argument_model_instance_round_trips_signature() -> Result<(), String> {
        let value = CheckedType::Primitive(CheckedPrimitiveType::Int);
        let signature = CheckedType::Function(
            vec![CheckedCallableParam {
                name: Some("value".to_owned()),
                ty: value.clone(),
                kind: CheckedCallableParamKind::Normal,
                has_default: true,
                is_mut: false,
                input_access: CheckedInputAccess::Inferred,
                is_partial_preset: false,
                native_owned: false,
            }],
            vec![value],
        );
        let record = CallableDefaultInstanceRecord {
            declaration: "call".to_owned(),
            arguments: vec![signature.clone()],
            owned_callable_slots: vec![0],
            original_callable: true,
            default_sources: Vec::new(),
            argument_models: vec![ArgumentModelBindingRecord {
                binder: "F".to_owned(),
                source: Some("supply".to_owned()),
                signature: signature.clone(),
                roles: vec![2],
                descriptions: vec![Some("Supplied value.".to_owned())],
                derives: vec!["Deserialize".to_owned()],
            }],
        };
        let decoded = decode_callable_default_instance(&encode_callable_default_instance(record)?)?;
        let [model] = decoded.argument_models.as_slice() else {
            return Err("expected one checked argument model".to_owned());
        };
        assert_eq!(model.signature, signature);
        assert_eq!(model.roles, [2]);
        assert_eq!(model.descriptions, [Some("Supplied value.".to_owned())]);
        assert_eq!(model.source.as_deref(), Some("supply"));
        assert_eq!(model.derives, ["Deserialize"]);
        Ok(())
    }
}

/// Encode complete enum inventories in their native order.
pub fn encode_enums(values: &[EnumDeclaration]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| {
            write_wire(
                ENUM_ROOT,
                &STORED_LAYOUT_ENUM_DECLARATION_SCHEMA,
                wire_enum_declaration(value)?,
            )
        })
        .collect()
}

/// Restore complete enum inventories without checking or lowering source.
pub fn decode_enums(values: &[Vec<u8>]) -> Result<Vec<EnumDeclaration>, String> {
    values
        .iter()
        .map(|value| {
            let row = read_wire(value, ENUM_ROOT, &STORED_LAYOUT_ENUM_DECLARATION_SCHEMA)?;
            read_enum_declaration(&row, &WirePositions::preserve())
        })
        .collect()
}

/// Encode complete zip-carrier inventories in their native order.
pub fn encode_zip_carriers(values: &[ZipCarrier]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| write_wire(ZIP_ROOT, &STORED_LAYOUT_ZIP_CARRIER_SCHEMA, wire_zip_carrier(value)?))
        .collect()
}

/// Restore complete zip-carrier inventories without checking or lowering source.
pub fn decode_zip_carriers(values: &[Vec<u8>]) -> Result<Vec<ZipCarrier>, String> {
    values
        .iter()
        .map(|value| {
            let row = read_wire(value, ZIP_ROOT, &STORED_LAYOUT_ZIP_CARRIER_SCHEMA)?;
            read_zip_carrier(&row, &WirePositions::preserve())
        })
        .collect()
}

/// Authenticate a whole checked carrier type with its real closed native-plan wire schema.
pub fn encode_checked_layout(value: &CheckedType) -> Result<Vec<u8>, String> {
    write_wire(
        CHECKED_LAYOUT_ROOT,
        &STORED_LAYOUT_CHECKED_TYPE_SCHEMA,
        wire_checked_type(value)?,
    )
}

/// Retain the declaration identity, closed argument structures, callable slots and role together.
pub fn encode_instance_request(
    declaration: &str,
    arguments: &[CheckedType],
    slots: &[i64],
    original: bool,
) -> Result<Vec<u8>, String> {
    let stored = StoredInstanceRequest {
        declaration: declaration.to_owned(),
        arguments: arguments.to_vec(),
        owned_callable_slots: slots.to_vec(),
        original_callable: original,
    };
    write_wire(
        INSTANCE_REQUEST_ROOT,
        &STORED_INSTANCE_REQUEST_SCHEMA,
        wire_stored_instance_request(&stored)?,
    )
}

/// Restore only the compiler's exact stored generic request and checked argument types.
pub fn decode_instance_request(encoded: &[u8]) -> Result<(String, Vec<CheckedType>, Vec<i64>, bool), String> {
    let row = read_wire(encoded, INSTANCE_REQUEST_ROOT, &STORED_INSTANCE_REQUEST_SCHEMA)?;
    let stored = read_stored_instance_request(&row, &WirePositions::preserve())?;
    Ok((
        stored.declaration,
        stored.arguments,
        stored.owned_callable_slots,
        stored.original_callable,
    ))
}

/// Write a default-specialized request with the existing ordinary identity and its exact extra authority.
pub fn encode_callable_default_instance(record: CallableDefaultInstanceRecord) -> Result<Vec<u8>, String> {
    if record.default_sources.is_empty() && record.argument_models.is_empty() {
        return Err("native specialized callable instance has no checked sources".into());
    }
    let instance = StoredInstanceRequest {
        declaration: record.declaration,
        arguments: record.arguments,
        owned_callable_slots: record.owned_callable_slots,
        original_callable: record.original_callable,
    };
    let mut fields = vec![
        required(b"\x5e\x8c\x03\xa9\x4c\x78", wire_stored_instance_request(&instance)?),
        required(
            b"\x03\x38\xc7\xb5\x82\xb1",
            list(&record.default_sources, wire_callable_default_source)?,
        ),
    ];
    if record.argument_models.is_empty() {
        return write_wire(
            CALLABLE_DEFAULT_INSTANCE_ROOT,
            &STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA,
            Wire::Record(fields),
        );
    }
    fields.push(required(
        b"\x48\x2a\x21\xc1\xec\x1f",
        list(&record.argument_models, wire_argument_model_binding)?,
    ));
    write_wire(
        ARGUMENT_MODEL_INSTANCE_ROOT,
        &STORED_ARGUMENT_MODEL_INSTANCE_SCHEMA,
        Wire::Record(fields),
    )
}

/// Read a specialized instance with its declared omission sources and its optional argument-model evidence.
pub fn decode_callable_default_instance(encoded: &[u8]) -> Result<CallableDefaultInstanceRecord, String> {
    let (row, projection) = match read_wire(
        encoded,
        CALLABLE_DEFAULT_INSTANCE_ROOT,
        &STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA,
    ) {
        Ok(row) => (row, false),
        Err(_) => (
            read_wire(
                encoded,
                ARGUMENT_MODEL_INSTANCE_ROOT,
                &STORED_ARGUMENT_MODEL_INSTANCE_SCHEMA,
            )?,
            true,
        ),
    };
    let fields = wire_fields(&row, if projection { 3 } else { 2 })?;
    let fields = |identity: &[u8]| {
        fields
            .iter()
            .find(|field| field.identity == identity)
            .map(|field| &field.value)
            .ok_or_else(|| "native specialized request field is absent".to_owned())
    };
    let default_sources = read_list(fields(b"\x03\x38\xc7\xb5\x82\xb1")?, read_callable_default_source)?;
    let argument_models = if projection {
        read_list(fields(b"\x48\x2a\x21\xc1\xec\x1f")?, read_argument_model_binding)?
    } else {
        Vec::new()
    };
    if default_sources.is_empty() && argument_models.is_empty() {
        return Err("native specialized callable instance has no checked sources".into());
    }
    let instance = read_stored_instance_request(fields(b"\x5e\x8c\x03\xa9\x4c\x78")?, &WirePositions::preserve())?;
    Ok(CallableDefaultInstanceRecord {
        declaration: instance.declaration,
        arguments: instance.arguments,
        owned_callable_slots: instance.owned_callable_slots,
        original_callable: instance.original_callable,
        default_sources,
        argument_models,
    })
}

/// Store one argument model independently of the physical ABI's reduced slot kinds.
fn wire_argument_model_binding(record: &ArgumentModelBindingRecord) -> Result<Wire, String> {
    Ok(Wire::Record(vec![
        required(b"\xb5\xe5\xdd\x90\x9a\x23", Wire::Text(record.binder.clone())),
        required(b"\x41\xcf\x67\x94\xba\x42", optional_text_wire(&record.source)),
        required(b"\x1a\x2f\xc2\x6d\xc7\xea", wire_checked_type(&record.signature)?),
        required(
            b"\x66\xcf\x55\x13\xb3\x74",
            list(&record.roles, |role| Ok(Wire::Unsigned(u128::from(*role))))?,
        ),
        required(
            b"\xa2\x0a\x74\x96\x58\x93",
            list(&record.descriptions, |doc| Ok(optional_text_wire(doc)))?,
        ),
        required(
            b"\xa8\x8f\xe6\xec\x61\x15",
            list(&record.derives, |derive| Ok(Wire::Text(derive.clone())))?,
        ),
    ]))
}

/// Restore the selected model's separate source, parameters, roles and documentation facts.
fn read_argument_model_binding(value: &Wire) -> Result<ArgumentModelBindingRecord, String> {
    let fields = wire_fields(value, 6)?;
    Ok(ArgumentModelBindingRecord {
        binder: text(&fields[5].value)?,
        source: read_optional(&fields[1].value, |values| text(&values[0]))?,
        signature: read_checked_type(&fields[0].value, &WirePositions::preserve())?,
        roles: read_list(&fields[2].value, unsigned_value)?,
        descriptions: read_list(&fields[3].value, |value| {
            read_optional(value, |values| text(&values[0]))
        })?,
        derives: read_list(&fields[4].value, text)?,
    })
}

/// The optional source and description strings use the same Crumb option encoding.
fn optional_text_wire(value: &Option<String>) -> Wire {
    match value {
        Some(value) => Wire::Some(vec![Wire::Text(value.clone())]),
        None => Wire::NoneValue,
    }
}

/// Encode a stable supplier, closed layout arguments and the default slots it can fulfill.
fn wire_callable_default_source(record: &CallableDefaultSourceRecord) -> Result<Wire, String> {
    let provider = match &record.provider_item {
        Some(item) => Wire::Some(vec![Wire::Text(item.clone())]),
        None => Wire::NoneValue,
    };
    Ok(Wire::Record(vec![
        required(b"\x65\x58\x83\x83\x31\xb7", Wire::integer(record.slot)),
        required(b"\x95\x5e\xd1\x0b\x73\xd6", Wire::Text(record.supplier.clone())),
        required(
            b"\x03\x69\xad\x2f\x39\x16",
            list(&record.supplier_type_arguments, wire_checked_type)?,
        ),
        required(
            b"\xf3\x49\x12\xa1\xd0\xfc",
            list(&record.omitted, |slot| Ok(Wire::integer(*slot)))?,
        ),
        required(b"\xba\x1c\x56\x6a\x4b\xad", Wire::Text(record.witness.clone())),
        required(b"\x96\xbd\xf6\x72\xf1\xa8", provider),
    ]))
}

/// Restore the declared fields in profile key order. The lowerer still authenticates all selections.
fn read_callable_default_source(value: &Wire) -> Result<CallableDefaultSourceRecord, String> {
    let fields = wire_fields(value, 6)?;
    let positions = WirePositions::preserve();
    Ok(CallableDefaultSourceRecord {
        supplier_type_arguments: read_list(&fields[0].value, |value| read_checked_type(value, &positions))?,
        slot: number(&fields[1].value)?,
        supplier: text(&fields[2].value)?,
        provider_item: read_optional(&fields[3].value, |values| text(&values[0]))?,
        witness: text(&fields[4].value)?,
        omitted: read_list(&fields[5].value, number)?,
    })
}

/// Allocation-free coordinates of a concrete layout declaration or field.
pub(crate) fn wire_source_span(value: &SourceSpan) -> Result<Wire, String> {
    Ok(Wire::Record(vec![
        required(b";\x9c5\x8f6\xf0", Wire::SourceFile(value.file.clone())),
        required(b"8\xa9\xc1\xe7!X", Wire::integer(value.line)),
        required(b"\x88\x1d_\xb6\x00\x90", Wire::integer(value.column)),
    ]))
}

/// Restore native shared-file storage through its owning constructor, after the read's coordinate mapping.
pub(crate) fn read_source_span(value: &Wire, positions: &WirePositions) -> Result<SourceSpan, String> {
    let fields = wire_fields(value, 3)?;
    let (file, line, column) = positions.apply(
        borrowed_text(&fields[1].value)?,
        number(&fields[0].value)?,
        number(&fields[2].value)?,
    )?;
    Ok(SourceSpan { file, line, column })
}
