//! Exact exclusive scalar parameter carriers preserve their checked referent and shape.

use super::{Scalar, source_parameter_type, source_return_type};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

/// Scalar parameters and returned reborrows preserve their exact referents; callable objects admit the same numeric
/// values.
#[test]
fn exclusive_scalar_inputs_keep_exact_referents() {
    for referent in [
        Scalar::Int,
        Scalar::Float,
        Scalar::Bool,
        Scalar::I32,
        Scalar::Decimal,
        Scalar::Unit,
        Scalar::StringMutRef,
        Scalar::ScalarMutRef(vec![Scalar::Int]),
    ] {
        let borrowed = Scalar::ScalarMutRef(vec![referent]);
        assert!(source_parameter_type(&borrowed));
        assert!(source_return_type(&borrowed));
    }
    let callable = Scalar::Closure(vec![Scalar::Decimal, Scalar::Decimal]);
    assert!(source_parameter_type(&callable));
    assert!(source_return_type(&callable));
}

/// Malformed arity and owned text cannot acquire scalar-input admission.
#[test]
fn exclusive_scalar_inputs_refuse_malformed_referents() {
    for elements in [vec![], vec![Scalar::Int, Scalar::Bool], vec![Scalar::String]] {
        assert!(!source_parameter_type(&Scalar::ScalarMutRef(elements)));
    }
}

/// A tuple admits the same exact numeric and frozen carriers as its individual fields.
#[test]
fn nested_tuple_signatures_retain_owned_frozen_carriers() {
    let tuple = Scalar::Tuple(vec![
        Scalar::U8,
        Scalar::FrozenBytes,
        Scalar::Tuple(vec![
            Scalar::FrozenCollection(
                collections::as_str(CollectionTypeId::FrozenList).into(),
                vec![Scalar::Float],
            ),
            Scalar::Int,
        ]),
    ]);
    assert!(source_parameter_type(&tuple));
    assert!(source_return_type(&tuple));
}
