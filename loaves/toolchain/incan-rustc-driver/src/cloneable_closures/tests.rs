//! Erased callable aliases retained by one native declaration.

use super::{Plan, PlanType};
use crate::native_requirements::NativeRequirements;
use crate::plan::{Function, Parameter, TupleElement};
use incan_mir_plan_native::source_span;

/// A frame that only sees a callable through another native type must still declare the exact erased object alias.
#[test]
fn a_callable_needs_its_alias_even_when_only_a_nested_parameter_reaches_it() {
    let signature = vec![PlanType::String, PlanType::Int];
    let callable = vec![PlanType::Closure(signature.clone())];
    let tuple = vec![TupleElement::Closure(signature.clone())];
    for parameter in [
        PlanType::ScalarRef(callable.clone()),
        PlanType::ScalarMutRef(callable.clone()),
        PlanType::TupleRef(tuple.clone()),
        PlanType::TupleMutRef(tuple),
        PlanType::BorrowingClosureRef(vec![callable[0].clone(), PlanType::Unit]),
        PlanType::ExclusiveClosureRef(vec![callable[0].clone(), PlanType::Unit]),
        PlanType::Boxed(callable),
    ] {
        let span = source_span("single_callback.incn", 1, 1);
        let function = Function::new(
            "forward".into(),
            vec![Parameter {
                name: "callback".into(),
                ty: parameter.clone(),
                span: span.clone(),
            }],
            PlanType::Unit,
            vec![],
            vec![],
            span.clone(),
        );
        let plan = Plan::new(vec![], vec![], vec![function], vec![], span);
        assert_eq!(
            NativeRequirements::from_plan(&plan).cloned_signatures,
            vec![signature.clone()],
            "{parameter:?}"
        );
    }
}
