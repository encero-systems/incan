//! Matched private native roster: complete declaration tables and concrete callable/requirement models.

use super::CheckedNativeRoster;
use crate::native_declarations::{CallableHeader, CallableHeaderAbi, DeclarationIndexes};
use crate::native_requirements::{InjectedBody, NativeRequirements};
use incan_mir_plan_native::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder};
use incan_mir_plan_native::{
    NativeCallableFacts, capture_native_callable_with_callees, capture_native_shape_authority,
    capture_native_shape_callee, restore_native_callable_with_callees, restore_native_shape_authority,
    restore_native_shape_callee,
};
use incan_mir_plan_native::{Plan, capture_native_declaration_tables, restore_native_declaration_tables};
use internal_models_bindings::{complete_view, take_mapped_bytes};
use std::cell::OnceCell;
use std::collections::BTreeMap;

#[path = "active_checked_roster_injected.rs"]
mod injected;
#[path = "active_checked_roster_requirements.rs"]
mod requirements;

const MAGIC: &[u8] = b"incan.native-roster/4\n";
const LIMIT: usize = 1_073_741_824;

thread_local! {
    static CODEC: OnceCell<Result<internal_models::NativeRosterRowCodec, String>> = const { OnceCell::new() };
}

/// Reuse immutable current-model metadata on its own thread; no selected request value remains here.
fn with_codec<T>(run: impl FnOnce(&internal_models::NativeRosterRowCodec) -> Result<T, String>) -> Result<T, String> {
    CODEC.with(|slot| {
        let codec =
            slot.get_or_init(|| incan_semantics_core::incan_call!(internal_models::prepare_native_roster_codec()));
        match codec {
            Ok(codec) => run(codec),
            Err(reason) => Err(reason.clone()),
        }
    })
}

/// The independently restored owners of the native declaration roster; executable products remain unopened.
pub(super) struct RosterReceipt {
    pub(super) declarations: Plan,
    pub(super) callables: Vec<CallableHeader>,
    pub(super) requirements: NativeRequirements,
    pub(super) indexes: DeclarationIndexes,
    pub(super) injected: BTreeMap<String, InjectedBody>,
}

/// Capture the complete declaration and requirement facts in one declared record without any opaque payload field.
pub(super) fn encode(roster: &CheckedNativeRoster) -> Result<Vec<u8>, String> {
    // The lookup indexes are derived from callable names and external declarations when restored.
    let CheckedNativeRoster {
        declarations,
        callables,
        requirements,
        indexes: _,
        injected,
    } = roster;
    let mut shapes = ShapeAuthorityBuilder::default();
    let receipt = internal_models::NativeRosterReceipt {
        format: 2,
        declarations: capture_native_declaration_tables(declarations)?,
        callables: callables
            .iter()
            .map(|value| capture_callable(value, &mut shapes))
            .collect::<Result<_, _>>()?,
        requirements: requirements::capture(requirements, &mut shapes)?,
        injected: injected::capture_map(injected, &mut shapes)?,
        shape_authority: capture_native_shape_authority(shapes.authority()?)?,
    };
    let record = with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::encode_native_roster_rows(codec, receipt))
    })?;
    if record.len() > LIMIT {
        return Err("native roster record exceeds its byte bound; reduce the selected unit".into());
    }
    let mut encoded = Vec::with_capacity(MAGIC.len() + record.len());
    encoded.extend_from_slice(MAGIC);
    encoded.extend(record);
    Ok(encoded)
}

/// Move the authenticated extent into one immutable owner and admit its payload without copying or shifting bytes.
pub(super) fn decode(mut encoded: Vec<u8>) -> Result<RosterReceipt, String> {
    if !encoded.starts_with(MAGIC) {
        return Err("unsupported native roster format; prepare it again with the matching compiler".into());
    }
    let payload_len = encoded.len() - MAGIC.len();
    if payload_len > LIMIT {
        return Err("native roster exceeds its byte bound; prepare the request again".into());
    }
    // The full moved extent owns the prefix; selected rows borrow a shared payload slice of the same allocation.
    let owner = take_mapped_bytes(&mut encoded)?;
    let whole = complete_view(&owner).ok_or("native roster has no complete immutable view; rebuild the request")?;
    let skip =
        i64::try_from(MAGIC.len()).map_err(|_| "native roster prefix exceeds its address; rebuild the request")?;
    let size =
        i64::try_from(payload_len).map_err(|_| "native roster payload exceeds its address; rebuild the request")?;
    let view = incan_semantics_core::incan_call!(internal_models_bindings::slice_view(&whole, skip, size))
        .ok_or("native roster payload lies outside its extent; rebuild the request")?;
    let mut directory =
        with_codec(|codec| incan_semantics_core::incan_call!(internal_models::open_native_roster_rows(codec, &view)))?;
    // Keep the whole request owner alive while every selected callable uses its same view and shape authority.
    for position in 0..directory.ranges.len() {
        let position = i64::try_from(position).map_err(|_| "native roster callable index exceeds its address")?;
        let callable = with_codec(|codec| {
            incan_semantics_core::incan_call!(internal_models::read_native_roster_callable(
                codec,
                &mut directory,
                position
            ))
        })?;
        directory.metadata.callables.push(callable);
    }
    let record = directory.metadata;
    let shapes = restore_native_shape_authority(record.shape_authority)?;
    let declarations = restore_native_declaration_tables(record.declarations)?;
    let callables = record
        .callables
        .into_iter()
        .map(|value| restore_callable(value, &shapes))
        .collect::<Result<Vec<_>, _>>()?;
    let indexes = DeclarationIndexes::for_names(
        callables.iter().map(|header| header.name.as_str()),
        &declarations.externals,
    );
    Ok(RosterReceipt {
        declarations,
        callables,
        indexes,
        requirements: requirements::restore(record.requirements, &shapes)?,
        injected: injected::restore_map(record.injected, &shapes)?,
    })
}

/// Borrow the already placed ABI and effect declarations without examining its function body.
fn capture_callable(
    value: &CallableHeader,
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<internal_models::NativeCallableRecord, String> {
    let CallableHeader { abi, native_effects } = value;
    let CallableHeaderAbi {
        name,
        parameters,
        return_type,
        is_async,
        span,
        future_callee,
        injected_call,
        rust_items,
        attributes,
        signature_lifetimes,
        generic_loans,
        retained_result_source,
        open_parameters,
        open_owner,
        leading_slots,
    } = abi;
    capture_native_callable_with_callees(
        NativeCallableFacts {
            name,
            parameters,
            return_type,
            is_async: *is_async,
            span,
            future_callee,
            injected_call,
            rust_items,
            attributes,
            signature_lifetimes,
            generic_loans,
            retained_result_source: *retained_result_source,
            open_parameters,
            open_owner,
            leading_slots: [&leading_slots[0], &leading_slots[1]],
            native_effects,
        },
        &mut |callee| capture_native_shape_callee(callee, shapes),
    )
}

/// Move each admitted ABI/effect fact into its existing driver owner; no inference runs at receipt admission.
fn restore_callable(
    value: internal_models::NativeCallableRecord,
    shapes: &ShapeAuthority,
) -> Result<CallableHeader, String> {
    let value = restore_native_callable_with_callees(value, &mut |callee| restore_native_shape_callee(callee, shapes))?;
    Ok(CallableHeader {
        abi: CallableHeaderAbi {
            name: value.name,
            parameters: value.parameters,
            return_type: value.return_type,
            is_async: value.is_async,
            span: value.span,
            future_callee: value.future_callee,
            injected_call: value.injected_call,
            rust_items: value.rust_items,
            attributes: value.attributes,
            signature_lifetimes: value.signature_lifetimes,
            generic_loans: value.generic_loans,
            retained_result_source: value.retained_result_source,
            open_parameters: value.open_parameters,
            open_owner: value.open_owner,
            leading_slots: value.leading_slots,
        },
        native_effects: value.native_effects,
    })
}

#[cfg(test)]
#[path = "active_checked_roster_controls.rs"]
mod controls;

/// Extend the existing transfer fixture with byte-preserving metadata controls and predecessor refusal.
#[cfg(test)]
pub(super) fn qualify(roster: &CheckedNativeRoster) -> Result<(), Box<dyn std::error::Error>> {
    let encoded = encode(roster)?;
    assert!(encoded.starts_with(MAGIC));
    assert!(decode(b"retired postcard roster".to_vec()).is_err());
    let restored = decode(encoded)?;
    assert_eq!(
        serde_json::to_value(roster.requirements.as_ref())?,
        serde_json::to_value(&restored.requirements)?
    );
    assert_eq!(
        serde_json::to_value(roster.callables.as_ref())?,
        serde_json::to_value(&restored.callables)?
    );
    assert_eq!(
        serde_json::to_value(roster.injected.as_ref())?,
        serde_json::to_value(&restored.injected)?
    );
    assert_eq!(
        serde_json::to_value(&restored.declarations)?,
        serde_json::to_value(roster.declarations.as_ref())?
    );
    assert_eq!(restored.callables.len(), roster.callables.len());
    controls::qualify(roster)?;
    Ok(())
}
