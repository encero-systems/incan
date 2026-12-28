//! A function item read as a callable value forwards each input the callable type passes differently from the frame.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::IncanInputAccess;

use crate::callable_adapters::InputTransfer;

/// A dictionary of text to integers, as a frame that stores it takes it.
fn owned() -> PlanType {
    PlanType::Dict(ListLeaf::Str, ListLeaf::Int)
}

/// The same dictionary as a callable type lends it.
fn lent() -> PlanType {
    PlanType::DictRef(ListLeaf::Str, ListLeaf::Int)
}

/// A frame that takes a collection owned copies the loan an inferred callable input passes, once, in its forwarder.
#[test]
fn an_inferred_collection_loan_is_copied_into_an_owned_input() -> Result<(), String> {
    let inferred = IncanInputAccess::Inferred;
    let transfer = InputTransfer::select(&lent(), &owned(), inferred, inferred)?;
    assert!(matches!(transfer, InputTransfer::Materialize));
    let list = PlanType::List(ListLeaf::Int, 1);
    let lent_list = PlanType::ListRef(ListLeaf::Int, 1);
    assert!(matches!(
        InputTransfer::select(&lent_list, &list, inferred, inferred)?,
        InputTransfer::Materialize
    ));
    assert!(InputTransfer::copies_any(
        &[PlanType::StringRef, lent(), PlanType::Int],
        &[PlanType::StringRef, owned(), PlanType::Int],
        &[inferred, inferred],
    ));
    Ok(())
}

/// Only an inferred loan of the same collection is copied: equal inputs need no forwarder, and an exclusive loan or
/// another collection is still refused.
#[test]
fn only_an_inferred_loan_of_the_same_collection_is_copied() -> Result<(), String> {
    let inferred = IncanInputAccess::Inferred;
    assert!(!InputTransfer::copies_any(
        &[owned(), owned()],
        &[owned(), owned()],
        &[inferred]
    ));
    assert!(!InputTransfer::copies_any(
        &[lent(), owned()],
        &[lent(), owned()],
        &[inferred]
    ));
    let exclusive = PlanType::DictMutRef(ListLeaf::Str, ListLeaf::Int);
    assert!(InputTransfer::select(&exclusive, &owned(), inferred, inferred).is_err());
    let other = PlanType::Set(ListLeaf::Str);
    assert!(InputTransfer::select(&lent(), &other, inferred, inferred).is_err());
    assert!(InputTransfer::select(&lent(), &owned(), IncanInputAccess::Exclusive, inferred).is_err());
    Ok(())
}

/// A lifted closure keeps every ordinary function result carrier, including nested tuples, loans, frozen handles,
/// callable results and open types. Admission never introduces a conversion or a copy of the returned value.
#[test]
fn closure_results_keep_the_ordinary_function_transfer_representation() -> Result<(), String> {
    use incan_mir_plan_native::{TupleElement, source_span};

    use crate::closure_evaluator::ClosureEvaluator;
    use crate::closures::{closure_arguments, return_representation};

    let body = super::bodies::empty_body("result");
    let span = source_span("results.incn", 1, 1);
    for result in [
        PlanType::Tuple(vec![TupleElement::Int, TupleElement::Enum(0, "OptionMemory".into())]),
        PlanType::Enum(0, "OptionResultTuple".into()),
        PlanType::Enum(1, "ResultTuple".into()),
        PlanType::Enum(2, "Union".into()),
        PlanType::Model(0, "Memory".into()),
        PlanType::ListRef(ListLeaf::Int, 1),
        PlanType::ScalarRef(vec![PlanType::Int]),
        PlanType::FunctionPointer(vec![PlanType::Int]),
        PlanType::Closure(vec![PlanType::Int]),
        PlanType::List(ListLeaf::U8, 1),
        PlanType::FrozenStr,
        PlanType::FrozenBytes,
        PlanType::FrozenCollection(
            incan_lang::lang::types::collections::as_str(
                incan_lang::lang::types::collections::CollectionTypeId::FrozenList,
            )
            .into(),
            vec![PlanType::Int],
        ),
        PlanType::Parameter(0, "T".into()),
    ] {
        let named = return_representation(&body, result)?;
        let signature = [PlanType::Int, named.clone()];
        assert_eq!(closure_arguments(&signature)?, vec![PlanType::Int]);
        let evaluator = ClosureEvaluator::checked("result", &[], &signature, 1, &span)?;
        assert_eq!(evaluator.signature().return_type, &named);
    }
    for frozen in [PlanType::FrozenStr, PlanType::FrozenBytes] {
        assert!(crate::closures::closure_capture_type(&frozen, false));
    }
    let input = PlanType::Tuple(vec![TupleElement::Int, TupleElement::List(ListLeaf::Str, 1)]);
    assert_eq!(closure_arguments(&[input.clone(), PlanType::Int])?, vec![input]);
    assert!(closure_arguments(&[]).is_err());
    Ok(())
}
