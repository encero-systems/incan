//! Exhaustive adapters for declared native shapes facts; no serialized value crosses this boundary.

use crate::body::{FieldLifecycle, FieldMetadata};
use crate::shape_metadata::{ShapeDeclaration, ShapeText, ShapeTextNode, ShapeVariant, StoredShape};

/// Borrow each StoredShape fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_stored_shape(value: &StoredShape) -> Result<internal_models::NativeStoredShape, String> {
    value.validate_spelling_graph()?;
    let StoredShape {
        root,
        declarations,
        spelling_graph,
    } = value;
    Ok(internal_models::NativeStoredShape {
        root: capture_native_shape_declaration(root)?,
        spelling_graph: spelling_graph.iter().map(capture_native_shape_text).collect(),
        declarations: declarations
            .iter()
            .map(capture_native_shape_declaration)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted StoredShape facts into the native owner without parsing or retaining a second document.
pub fn restore_native_stored_shape(value: internal_models::NativeStoredShape) -> Result<StoredShape, String> {
    let shape = StoredShape {
        root: restore_native_shape_declaration(value.root)?,
        spelling_graph: value
            .spelling_graph
            .into_iter()
            .map(restore_native_shape_text)
            .collect(),
        declarations: value
            .declarations
            .into_iter()
            .map(restore_native_shape_declaration)
            .collect::<Result<_, String>>()?,
    };
    shape.validate_spelling_graph()?;
    Ok(shape)
}

/// Borrow each ShapeDeclaration fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_shape_declaration(
    value: &ShapeDeclaration,
) -> Result<internal_models::NativeShapeDeclaration, String> {
    let ShapeDeclaration {
        name,
        identity,
        renamed_from,
        renamed_from_lifecycle,
        selector,
        spelling,
        fields,
        variants,
        identity_absence,
        reaches,
    } = value;
    Ok(internal_models::NativeShapeDeclaration {
        name: name.clone(),
        identity: identity.clone(),
        renamed_from: renamed_from.clone(),
        renamed_from_lifecycle: renamed_from_lifecycle
            .as_ref()
            .map(capture_native_field_lifecycle)
            .transpose()?,
        selector: selector.clone(),
        spelling: *spelling,
        fields: fields
            .iter()
            .map(capture_native_field_metadata)
            .collect::<Result<_, String>>()?,
        variants: variants
            .iter()
            .map(capture_native_shape_variant)
            .collect::<Result<_, String>>()?,
        identity_absence: identity_absence.clone(),
        reaches: reaches.clone(),
    })
}

/// Move admitted ShapeDeclaration facts into the native owner without parsing or retaining a second document.
pub fn restore_native_shape_declaration(
    value: internal_models::NativeShapeDeclaration,
) -> Result<ShapeDeclaration, String> {
    Ok(ShapeDeclaration {
        name: value.name,
        identity: value.identity,
        renamed_from: value.renamed_from,
        renamed_from_lifecycle: value
            .renamed_from_lifecycle
            .map(restore_native_field_lifecycle)
            .transpose()?,
        selector: value.selector,
        spelling: value.spelling,
        fields: value
            .fields
            .into_iter()
            .map(restore_native_field_metadata)
            .collect::<Result<_, String>>()?,
        variants: value
            .variants
            .into_iter()
            .map(restore_native_shape_variant)
            .collect::<Result<_, String>>()?,
        identity_absence: value.identity_absence,
        reaches: value.reaches,
    })
}

/// Borrow each FieldLifecycle fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_field_lifecycle(value: &FieldLifecycle) -> Result<internal_models::NativeFieldLifecycle, String> {
    let FieldLifecycle {
        since,
        retire_in,
        message,
        by,
        issue,
    } = value;
    Ok(internal_models::NativeFieldLifecycle {
        since: since.clone(),
        retire_in: retire_in.clone(),
        message: message.clone(),
        by: by.clone(),
        issue: issue.clone(),
    })
}

/// Move admitted FieldLifecycle facts into the native owner without parsing or retaining a second document.
pub fn restore_native_field_lifecycle(value: internal_models::NativeFieldLifecycle) -> Result<FieldLifecycle, String> {
    Ok(FieldLifecycle {
        since: value.since,
        retire_in: value.retire_in,
        message: value.message,
        by: value.by,
        issue: value.issue,
    })
}

/// Borrow each FieldMetadata fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_field_metadata(value: &FieldMetadata) -> Result<internal_models::NativeFieldMetadata, String> {
    let FieldMetadata {
        name,
        record_identity,
        record_canonical,
        renamed_from,
        renamed_from_lifecycle,
        position,
        default_is_empty,
        stored_type,
        stored_identity_absence,
        alias,
        description,
        type_name,
        has_default,
    } = value;
    Ok(internal_models::NativeFieldMetadata {
        name: name.clone(),
        record_identity: record_identity.clone(),
        record_canonical: *record_canonical,
        renamed_from: renamed_from.clone(),
        renamed_from_lifecycle: renamed_from_lifecycle
            .as_ref()
            .map(capture_native_field_lifecycle)
            .transpose()?,
        position: *position,
        default_is_empty: *default_is_empty,
        stored_type: stored_type.clone(),
        stored_identity_absence: stored_identity_absence.clone(),
        alias: alias.clone(),
        description: description.clone(),
        type_name: type_name.clone(),
        has_default: *has_default,
    })
}

/// Move admitted FieldMetadata facts into the native owner without parsing or retaining a second document.
pub fn restore_native_field_metadata(value: internal_models::NativeFieldMetadata) -> Result<FieldMetadata, String> {
    Ok(FieldMetadata {
        name: value.name,
        record_identity: value.record_identity,
        record_canonical: value.record_canonical,
        renamed_from: value.renamed_from,
        renamed_from_lifecycle: value
            .renamed_from_lifecycle
            .map(restore_native_field_lifecycle)
            .transpose()?,
        position: value.position,
        default_is_empty: value.default_is_empty,
        stored_type: value.stored_type,
        stored_identity_absence: value.stored_identity_absence,
        alias: value.alias,
        description: value.description,
        type_name: value.type_name,
        has_default: value.has_default,
    })
}

/// Borrow each ShapeVariant fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_shape_variant(value: &ShapeVariant) -> Result<internal_models::NativeShapeVariant, String> {
    let ShapeVariant {
        name,
        identity,
        renamed_from,
        renamed_from_lifecycle,
        fields,
    } = value;
    Ok(internal_models::NativeShapeVariant {
        name: name.clone(),
        identity: identity.clone(),
        renamed_from: renamed_from.clone(),
        renamed_from_lifecycle: renamed_from_lifecycle
            .as_ref()
            .map(capture_native_field_lifecycle)
            .transpose()?,
        fields: fields
            .iter()
            .map(capture_native_field_metadata)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted ShapeVariant facts into the native owner without parsing or retaining a second document.
pub fn restore_native_shape_variant(value: internal_models::NativeShapeVariant) -> Result<ShapeVariant, String> {
    Ok(ShapeVariant {
        name: value.name,
        identity: value.identity,
        renamed_from: value.renamed_from,
        renamed_from_lifecycle: value
            .renamed_from_lifecycle
            .map(restore_native_field_lifecycle)
            .transpose()?,
        fields: value
            .fields
            .into_iter()
            .map(restore_native_field_metadata)
            .collect::<Result<_, String>>()?,
    })
}

/// Copy compact tokens once at the native ownership boundary, never rendering an expanded spelling.
pub(super) fn capture_native_shape_text(node: &ShapeTextNode) -> internal_models::NativeShapeTextNode {
    use internal_models::NativeShapeText as Native;
    let value = match &node.value {
        ShapeText::Text(text) => Native::Text(text.clone()),
        ShapeText::Sequence(prefix, separator, suffix, children) => {
            Native::Sequence(prefix.clone(), separator.clone(), suffix.clone(), children.clone())
        }
        ShapeText::Nominal(body) => Native::Nominal(*body),
        ShapeText::Union(children) => Native::Union(children.clone()),
        ShapeText::Unavailable => Native::Unavailable,
    };
    internal_models::NativeShapeTextNode {
        key: node.key.clone(),
        value,
    }
}

/// Move checked graph tokens into their native owner without retaining a second syntax tree.
pub(super) fn restore_native_shape_text(node: internal_models::NativeShapeTextNode) -> ShapeTextNode {
    use internal_models::NativeShapeText as Native;
    let value = match node.value {
        Native::Text(text) => ShapeText::Text(text),
        Native::Sequence(prefix, separator, suffix, children) => {
            ShapeText::Sequence(prefix, separator, suffix, children)
        }
        Native::Nominal(body) => ShapeText::Nominal(body),
        Native::Union(children) => ShapeText::Union(children),
        Native::Unavailable => ShapeText::Unavailable,
    };
    ShapeTextNode { key: node.key, value }
}
