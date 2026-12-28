//! Publication facts share the namespace record and its input identity.
use super::{Description, ModelField, enum_schema, variant_schema};
#[path = "publication_0.rs"]
mod part_0;
#[path = "publication_1.rs"]
mod part_1;
#[path = "publication_2.rs"]
mod part_2;
#[path = "publication_3.rs"]
mod part_3;

/// Return the typed descriptions owned by this publication field group.
pub(super) fn descriptions() -> Vec<Description> {
    let mut result = Vec::new();
    result.extend(part_0::descriptions());
    result.extend(part_1::descriptions());
    result.extend(part_2::descriptions());
    result.extend(part_3::descriptions());
    result.extend(native_meaning_descriptions());
    result
}

/// Describe retained native proofs and their exact compiler node identities.
fn native_meaning_descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\xa2\x23\xa7\x8e\x81\x67\x00",
            "incan.checked-publication.NativeMeaning",
            &[
                ModelField::new(b"\x23\x0d\x83\x58\xdc\x8e", "body", "string"),
                ModelField::new(b"\x5f\x16\x1c\x91\x49\x88", "scope", "string"),
                ModelField::new(b"\xca\xf9\xf9\x06\xb1\x6a", "documentation", "option<string>"),
            ],
        ),
        publication_description(
            b"\x41\xa2\x26\xc6\xcd\xc1\x00",
            "incan.checked-publication.CompilerNodeId",
            &[
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@d83279fe0312"),
                ModelField::new(b"\xa0\xaf\x9f\x86\x5b\xf6", "path", "string"),
            ],
        ),
        enum_schema(
            b"\xd8\x32\x79\xfe\x03\x12\x00",
            "incan.checked-publication.CompilerNodeKind",
            vec![
                variant_schema(b"\x59\xde\x12\x1d\xb1\xb8", "Package", &[]),
                variant_schema(b"\xf1\x48\x22\x4a\xe4\x4f", "Module", &[]),
                variant_schema(b"\x76\x09\x34\x2d\xc4\x66", "Declaration", &[]),
                variant_schema(b"\x61\x71\xb2\xa4\x61\x20", "Statement", &[]),
                variant_schema(b"\xc6\x74\x15\xbc\xff\x32", "Expression", &[]),
                variant_schema(b"\x8c\x31\xe6\xe7\x22\x30", "Local", &[]),
                variant_schema(b"\xba\xad\xdf\x70\xfb\x5d", "Type", &[]),
            ],
        ),
    ]
}

/// Use the namespace's exact canonical and empty-extension policies for the same field identities.
pub(super) fn publication_description(key: &[u8], name: &str, fields: &[ModelField]) -> Description {
    let fields = fields
        .iter()
        .map(|field| ModelField {
            canonical: super::namespace_field_is_canonical(&field.identity),
            ..field.clone()
        })
        .collect::<Vec<_>>();
    crate::crumb_rows::model_description_with(key, name, &fields, |field| {
        let empty = [
            super::CALLABLE_RESULT_DEPENDENCY,
            super::METHOD_READ_DECORATORS,
            super::REGISTRY_SUBJECTS,
        ]
        .iter()
        .any(|id| field.identity == id.to_be_bytes()[2..]);
        crate::crumb_rows::description_field_with_absence(field, if empty { "empty" } else { "required" })
    })
}
