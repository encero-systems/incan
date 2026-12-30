//! Shape-bearing native calls name immutable facts in their owning file, never another inline graph.

use crate::body::{Callee, CalleeKind};
use crate::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder, ShapeReference};

use super::{capture_native_callee, capture_native_source_span, restore_native_callee, restore_native_source_span};

/// Capture ordinary callees as before and intern a shape-bearing call directly, without copying its entire graph.
pub fn capture_native_shape_callee(
    value: &Callee,
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<internal_models::NativeCallee, String> {
    let CalleeKind::ShapeMetadata(accessor, carrier, shape) = &value.kind else {
        return capture_native_callee(value);
    };
    let reference = shapes.admit(shape)?;
    Ok(internal_models::NativeCallee {
        kind: internal_models::NativeCalleeKind::ShapeReference(accessor.clone(), *carrier, reference.digest.to_vec()),
        span: capture_native_source_span(&value.span)?,
    })
}

/// Restore only digest-bound shape references through this file's authority; inline shapes are an invalid transport.
pub fn restore_native_shape_callee(
    value: internal_models::NativeCallee,
    shapes: &ShapeAuthority,
) -> Result<Callee, String> {
    match value.kind {
        internal_models::NativeCalleeKind::ShapeReference(accessor, carrier, digest) => {
            let digest = digest
                .as_slice()
                .try_into()
                .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native callee shape digest has another width; rebuild the native request")?;
            Ok(Callee {
                kind: CalleeKind::ShapeMetadata(accessor, carrier, shapes.restore(ShapeReference { digest })?),
                span: restore_native_source_span(value.span)?,
            })
        }
        internal_models::NativeCalleeKind::ShapeMetadata(..) => {
            Err("native product callee embeds a competing shape; rebuild the native request".into())
        }
        kind => restore_native_callee(internal_models::NativeCallee { kind, span: value.span }),
    }
}

/// Transfer each unique authority payload once into the roster's declared current model.
pub fn capture_native_shape_authority(value: &ShapeAuthority) -> Result<internal_models::NativeShapeAuthority, String> {
    Ok(internal_models::NativeShapeAuthority {
        nodes: value
            .nodes
            .iter()
            .map(super::shapes::capture_native_shape_text)
            .collect(),
        declarations: value
            .declarations
            .iter()
            .map(super::capture_native_shape_declaration)
            .collect::<Result<_, _>>()?,
        selections: value
            .selections
            .iter()
            .map(|selection| internal_models::NativeShapeSelection {
                root: selection.root,
                declarations: selection.declarations.clone(),
                nodes: selection.nodes.clone(),
                digest: selection.digest.to_vec(),
            })
            .collect(),
    })
}

/// Move the roster's one typed authority into its immutable native owner before restoring any callee reference.
pub fn restore_native_shape_authority(value: internal_models::NativeShapeAuthority) -> Result<ShapeAuthority, String> {
    let selections = value
        .selections
        .into_iter()
        .map(|selection| {
            Ok(crate::shape_authority::ShapeSelection {
                root: selection.root,
                declarations: selection.declarations,
                nodes: selection.nodes,
                digest: selection
                    .digest
                    .as_slice()
                    .try_into()
                    .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native roster shape digest has another width; rebuild the native request")?,
            })
        })
        .collect::<Result<_, String>>()?;
    ShapeAuthority::from_parts(
        value
            .nodes
            .into_iter()
            .map(super::shapes::restore_native_shape_text)
            .collect(),
        value
            .declarations
            .into_iter()
            .map(super::restore_native_shape_declaration)
            .collect::<Result<_, _>>()?,
        selections,
    )
}
