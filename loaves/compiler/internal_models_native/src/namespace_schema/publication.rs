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
    result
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
