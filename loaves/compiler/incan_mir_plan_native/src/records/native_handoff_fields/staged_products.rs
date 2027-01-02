//! The complete native product's thread-confined current dictionary and exact schema header.

use std::cell::OnceCell;

use internal_models_bindings::MappedView;

use super::{
    capture_native_external_function, capture_native_function_with_callees, capture_native_shape_callee,
    restore_native_external_function, restore_native_function_with_callees, restore_native_shape_callee,
};
use crate::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder};
use crate::{ExternalFunction, Function};

thread_local! {
    /// Immutable compiler declaration facts, never request bodies, positions, file names or retained mappings.
    static CODEC: OnceCell<Result<internal_models::NativeStagedProductCodec, String>> = const { OnceCell::new() };
    #[cfg(test)]
    static DICTIONARIES_PREPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reuse one current-model dictionary on this thread. Keeping the Rc-based Incan owner here leaves the native body
/// source Send + Sync without claiming that an Incan dictionary is thread safe. The bounded compatibility cache
/// holds only compiler model metadata and expires with the thread.
fn with_codec<T>(
    run: impl FnOnce(&internal_models::NativeStagedProductCodec) -> Result<T, String>,
) -> Result<T, String> {
    CODEC.with(|codec| {
        let codec = codec.get_or_init(|| {
            #[cfg(test)]
            DICTIONARIES_PREPARED.with(|count| count.set(count.get() + 1));
            incan_semantics_core::incan_call!(internal_models::prepare_native_staged_product_codec())
        });
        run(codec.as_ref().map_err(Clone::clone)?)
    })
}

/// Count actual declaration-dictionary preparations independently of file admissions and selected row reads.
#[cfg(test)]
pub(crate) fn staged_dictionary_preparations() -> usize {
    DICTIONARIES_PREPARED.with(std::cell::Cell::get)
}

/// Return the one canonical empty-row Crumb envelope that binds a products file's complete current model.
pub fn staged_native_product_schema() -> Result<Vec<u8>, String> {
    with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::native_staged_product_header(codec)
        ))
    })
}

/// Walk one changed function and its runtime facts directly to a bare declared cell. No schema or writer-side
/// reconstruction belongs to an individual product.
pub fn encode_staged_native_product(
    function: &Function,
    externals: &[ExternalFunction],
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<Vec<u8>, String> {
    let value = internal_models::NativeStagedProduct {
        function: capture_native_function_with_callees(function, &mut |callee| {
            capture_native_shape_callee(callee, shapes)
        })?,
        externals: externals
            .iter()
            .map(capture_native_external_function)
            .collect::<Result<_, _>>()?,
    };
    with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::encode_prepared_native_staged_product(codec, &value))
    })
}

/// Restore one owned selected function under the shared current dictionary, on its own extent-sized allowance.
pub fn decode_staged_native_product(
    bytes: Vec<u8>,
    shapes: &ShapeAuthority,
) -> Result<(Function, Vec<ExternalFunction>), String> {
    let value = with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::decode_prepared_native_staged_product(codec, bytes))
    })?;
    restore_product(value, shapes)
}

/// Restore one selected immutable mapped function without copying its bytes or rereading the file schema.
pub fn decode_staged_native_product_view(
    view: MappedView,
    shapes: &ShapeAuthority,
) -> Result<(Function, Vec<ExternalFunction>), String> {
    let value = with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::decode_prepared_native_staged_product_view(codec, view))
    })?;
    restore_product(value, shapes)
}

/// Move all selected function facts into native owners while sharing their immutable source-file handles.
fn restore_product(
    value: internal_models::NativeStagedProduct,
    shapes: &ShapeAuthority,
) -> Result<(Function, Vec<ExternalFunction>), String> {
    crate::span_file::with_decoded_span_files(|| {
        Ok((
            restore_native_function_with_callees(value.function, &mut |callee| {
                restore_native_shape_callee(callee, shapes)
            })?,
            value
                .externals
                .into_iter()
                .map(restore_native_external_function)
                .collect::<Result<_, _>>()?,
        ))
    })
}

/// Encode only current placement facts under the products file's existing dictionary.
pub fn encode_staged_retained_frame(value: &internal_models::StagedRetainedFrame) -> Result<Vec<u8>, String> {
    with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::encode_prepared_staged_retained_frame(codec, value))
    })
}

/// Reconstruct one selected bare placement row without admitting another schema.
pub fn decode_staged_retained_frame(bytes: Vec<u8>) -> Result<internal_models::StagedRetainedFrame, String> {
    with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::decode_prepared_staged_retained_frame(codec, bytes))
    })
}
