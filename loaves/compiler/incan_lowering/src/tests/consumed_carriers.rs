//! A carrier read for the last time gives its present payload up. Any other read copies the payload out of it, or lends
//! it when the result is only read.

use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::surface::option_methods::OptionMethodId;
use std::sync::Arc;

use incan_mir_plan_native::{
    Carrier, EnumDeclaration, EnumVariant, ListLeaf, Local, OperandKind, Place, PlanType, Projection, RvalueKind,
    StatementKind, carrier_index, source_span,
};
use incan_semantics_core::body_ir::{BodyIrModule, Constant, Operand as SourceOperand};

use crate::call_arguments::shared_nominal_argument;
use crate::frame::Builder;
use crate::native_type_identity::ConstructorIndex;
use crate::options::{CarrierSource, PayloadAccess, lower_carrier_method_plan};
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The local holding `Option[bytes]` and the local receiving its payload.
const CARRIER: i64 = 1;
const PAYLOAD: i64 = 2;

fn bytes() -> PlanType {
    PlanType::List(ListLeaf::U8, 1)
}

/// A frame whose local 1 owns an `Option[bytes]` and whose local 2, of type `result`, receives the unwrapped payload.
fn option_builder(result: PlanType) -> Builder {
    let span = source_span("consumed_carriers.incn", 1, 1);
    let mut option = EnumDeclaration::new(
        "__IncanCarrier0".into(),
        false,
        vec![
            EnumVariant {
                name: "None".into(),
                fields: Vec::new(),
            },
            EnumVariant {
                name: "Some".into(),
                fields: vec![bytes()],
            },
        ],
        vec![derives::as_str(DeriveId::Clone).into()],
        span.clone(),
    );
    option.carrier = Carrier::Option;
    let locals = [
        PlanType::Unit,
        PlanType::Enum(carrier_index(0), "__IncanCarrier0".into()),
        result,
    ]
    .into_iter()
    .map(|ty| Local { ty, span: span.clone() })
    .collect();
    let module = BodyIrModule::declarations_only("test_consumed_carriers".into());
    let program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    let mut builder = synthetic_builder(
        program,
        SyntheticFrame {
            locals,
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: "test_consumed_carriers".into(),
            unions: Vec::new(),
            intrinsics: vec![option],
            name: "test_consumed_carriers".into(),
            owned: vec![CARRIER],
        },
    );
    builder.new_block(&span);
    builder
}

/// Unwrap local 1 into local 2 and return how the payload store reads it, with the native calls the frame declared and
/// the locals it still owns.
fn unwrapped(payload: PayloadAccess) -> Result<(OperandKind, Vec<String>, Vec<i64>), String> {
    let span = source_span("consumed_carriers.incn", 2, 5);
    let mut builder = option_builder(match payload {
        PayloadAccess::Lend => PlanType::ListRef(ListLeaf::U8, 1),
        PayloadAccess::Move | PayloadAccess::Copy => bytes(),
    });
    let place = |local| Place {
        local,
        projection: Projection::Whole,
        span: span.clone(),
    };
    let source = CarrierSource {
        place: place(CARRIER),
        payload,
    };
    lower_carrier_method_plan(
        &mut builder,
        Some(OptionMethodId::Unwrap),
        None,
        source,
        place(PAYLOAD),
        None,
        &span,
    )?;
    let stores = builder
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(place, value) if place.local == PAYLOAD => Some(value.kind.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [RvalueKind::Use(operand)] = stores.as_slice() else {
        return Err(format!("expected one payload store, found {stores:?}"));
    };
    let externals = builder.externals.iter().map(|external| external.path.clone()).collect();
    Ok((operand.kind.clone(), externals, builder.owned))
}

/// `Some(held()).unwrap()` and an owned local's last `unwrap()` move the payload out; a carrier read again keeps it.
#[test]
fn a_consumed_carrier_gives_up_its_payload() -> Result<(), String> {
    let (moved, externals, _) = unwrapped(PayloadAccess::Move)?;
    let OperandKind::Move(payload) = moved else {
        return Err(format!("a consumed carrier's payload was read as {moved:?}"));
    };
    assert_eq!(payload.local, CARRIER);
    assert!(matches!(payload.projection, Projection::VariantField(1, 0, _)));
    assert_eq!(externals, ["incan_native_runtime::unwrap_none"]);
    let (kept, externals, _) = unwrapped(PayloadAccess::Copy)?;
    let OperandKind::Move(copy) = kept else {
        return Err(format!("a kept carrier's payload copy was read as {kept:?}"));
    };
    assert_ne!(copy.local, CARRIER, "a carrier read again must keep its payload");
    assert_eq!(externals.len(), 2, "a kept carrier copies its payload: {externals:?}");
    Ok(())
}

/// A result that is only read borrows the payload: nothing is cloned, and the carrier stays the only owner.
#[test]
fn a_lent_payload_stays_in_its_carrier() -> Result<(), String> {
    let (lent, externals, owned) = unwrapped(PayloadAccess::Lend)?;
    assert!(
        matches!(lent, OperandKind::Copy(_)),
        "a lent payload was read as {lent:?}"
    );
    assert_eq!(externals, ["incan_native_runtime::unwrap_none"]);
    assert_eq!(owned, [CARRIER]);
    Ok(())
}

/// `slot.unwrap_or(None)` lends its default like a stored one: `None` has no storage, so the frame gives it some.
#[test]
fn a_lent_default_without_storage_gets_its_own() -> Result<(), String> {
    let span = source_span("consumed_carriers.incn", 3, 5);
    let lent = PlanType::EnumRef(carrier_index(0), "__IncanCarrier0".into());
    let mut builder = option_builder(lent.clone());
    let default = SourceOperand::Constant(Constant::None);
    let loan = shared_nominal_argument(&mut builder, &default, &lent, &span)?;
    let OperandKind::Copy(loan) = loan.kind else {
        return Err(format!("a lent default was read as {:?}", loan.kind));
    };
    let borrowed = builder
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .find_map(|statement| match &statement.kind {
            StatementKind::Assign(place, value) if place.local == loan.local => Some(value.kind.clone()),
            _ => None,
        });
    let Some(RvalueKind::Borrow(storage)) = borrowed else {
        return Err(format!("a lent default was stored as {borrowed:?}"));
    };
    assert_ne!(storage.local, CARRIER);
    assert_eq!(builder.owned, [CARRIER, storage.local]);
    Ok(())
}
