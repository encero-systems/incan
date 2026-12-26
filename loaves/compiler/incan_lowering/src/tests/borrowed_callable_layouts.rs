//! A borrowed Callable has one layout per checked type: a borrow of a held Callable is a reference to the owned
//! Callable, and a borrow of a function value, as a Rust map's `get` lends one, is a reference to the function pointer.

use incan_mir_plan_native::PlanType;
use incan_semantics_core::{IncanPrimitiveType, IncanType, OWNED_CALLABLE_STORAGE, function_type};

use crate::layout_types::native_source_type;
use crate::native_type_identity::constructor_index;

/// The native layout of one checked type, with no declarations in scope.
fn layout(ty: &IncanType) -> Result<PlanType, String> {
    native_source_type(&constructor_index(&[]), &[], &[], &[], ty, &[], "")
}

/// `Borrowed[Callable[...]]` checks as a borrow of a held Callable; a borrow of a bare function type lends the function
/// pointer it names, which is what a Rust map of function values hands out.
#[test]
fn a_borrowed_function_value_is_a_reference_to_its_pointer_and_a_borrowed_held_callable_to_its_closure()
-> Result<(), String> {
    let function = function_type(Vec::new(), IncanType::Primitive(IncanPrimitiveType::Int));
    let pointer = layout(&IncanType::Ref(Box::new(function.clone())))?;
    assert_eq!(
        pointer,
        PlanType::ScalarRef(vec![PlanType::FunctionPointer(vec![PlanType::Int])])
    );
    let held = IncanType::Generic {
        base: OWNED_CALLABLE_STORAGE.to_string(),
        args: vec![function],
    };
    let closure = layout(&IncanType::Ref(Box::new(held)))?;
    assert!(
        matches!(&closure, PlanType::ScalarRef(referent) if matches!(referent.as_slice(), [PlanType::Closure(_)])),
        "{closure:?}"
    );
    Ok(())
}
