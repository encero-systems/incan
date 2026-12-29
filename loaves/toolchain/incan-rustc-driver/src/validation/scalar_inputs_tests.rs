//! Exact exclusive scalar parameter carriers preserve their checked referent and shape.

use super::{Scalar, source_parameter_type, source_return_type};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

/// Scalar parameters and returned reborrows preserve their exact referents, frozen values included, so a `mut` frozen
/// parameter writes through to its caller; callable objects admit the same numeric values.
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
        Scalar::FrozenStr,
        Scalar::FrozenBytes,
        Scalar::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenList).into(),
            vec![Scalar::Int],
        ),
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
fn nested_tuple_signatures_retain_owned_frozen_carriers() -> Result<(), Box<dyn std::error::Error>> {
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
    for result in [
        tuple,
        Scalar::FrozenStr,
        Scalar::FrozenBytes,
        Scalar::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenSet).into(),
            vec![Scalar::Int],
        ),
        Scalar::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![Scalar::String, Scalar::Int],
        ),
    ] {
        assert!(source_return_type(&result));
        assert!(super::callable_object_signature(&[Scalar::Int, result]));
    }
    validate_native_call_sites()?;
    validate_permanent_entry_errors();
    Ok(())
}

/// Distinct source sites retain independent native const equations; a duplicate record at one site still refuses.
fn validate_native_call_sites() -> Result<(), Box<dyn std::error::Error>> {
    use crate::plan::{ExternalFunction, Plan, PlanType};
    use incan_mir_plan_native::source_span;
    let span = source_span("calls.incn", 1, 1);
    let callback = PlanType::FunctionPointer(vec![PlanType::USize, PlanType::U8]);
    let first = ExternalFunction {
        loan_contract: Default::default(),
        path: "std::array::from_fn".into(),
        type_arguments: vec![PlanType::U8, callback.clone()],
        parameters: vec![callback],
        return_type: PlanType::NativeArray(vec![PlanType::U8], 16),
        span: span.clone(),
    };
    let mut second = first.clone();
    second.span = source_span("calls.incn", 2, 1);
    second.return_type = PlanType::NativeArray(vec![PlanType::U8], 8);
    let mut plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), vec![first, second], span.clone());
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let bytes = postcard::to_allocvec(&indexes)?;
    assert_eq!(
        indexes.externals_at(&plan.externals, "std::array::from_fn", &plan.externals[1].span),
        [1]
    );
    assert_eq!(postcard::to_allocvec(&indexes)?, bytes);
    let restored: crate::native_declarations::DeclarationIndexes = postcard::from_bytes(&bytes)?;
    assert_eq!(
        restored.externals_at(&plan.externals, "std::array::from_fn", &plan.externals[0].span),
        [0]
    );
    let legacy: (
        std::collections::HashMap<String, usize>,
        std::collections::HashSet<usize>,
        std::collections::HashMap<String, Vec<usize>>,
    ) = postcard::from_bytes(&bytes)?;
    assert_eq!(legacy.2.get("std::array::from_fn"), Some(&vec![0, 1]));
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    let function = crate::plan::Function::new(
        "probe".into(),
        Vec::new(),
        PlanType::Unit,
        Vec::new(),
        Vec::new(),
        span.clone(),
    );
    let callee = crate::plan::Callee {
        kind: crate::plan::CalleeKind::Instantiated(
            "std::array::from_fn".into(),
            plan.externals[1].type_arguments.clone(),
        ),
        span: plan.externals[1].span.clone(),
    };
    assert_eq!(
        super::signature(&declarations, &function, &callee)?.1,
        Scalar::NativeArray(vec![Scalar::U8], 8)
    );
    let validate = |plan: &Plan| {
        let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
        let declarations = crate::native_declarations::DeclarationInputs::from_plan(plan, &indexes);
        super::validate(&declarations, &plan.functions, true)
    };
    validate(&plan)?;
    plan.externals.push(ExternalFunction {
        loan_contract: Default::default(),
        path: "runtime::shared".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Bool],
        return_type: PlanType::String,
        span: span.clone(),
    });
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    let canonical = crate::plan::Callee {
        kind: crate::plan::CalleeKind::External("runtime::shared".into()),
        span: source_span("calls.incn", 3, 1),
    };
    assert_eq!(
        super::signature(&declarations, &function, &canonical)?.1,
        Scalar::String
    );
    plan.externals[2].type_arguments = vec![PlanType::Bool];
    let mut repeated = plan.externals[2].clone();
    repeated.span = source_span("calls.incn", 4, 1);
    plan.externals.push(repeated);
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    let instantiated = crate::plan::Callee {
        kind: crate::plan::CalleeKind::Instantiated("runtime::shared".into(), vec![PlanType::Bool]),
        span: canonical.span,
    };
    let signatures = crate::native_signatures::NativeSignatures::default();
    let declarations = declarations.with_native_signatures(&signatures);
    assert_eq!(
        super::signature(&declarations, &function, &instantiated)?.1,
        Scalar::String
    );
    assert_eq!(
        super::signature(&declarations, &function, &callee)?.1,
        Scalar::NativeArray(vec![Scalar::U8], 8)
    );
    let mut missing = callee;
    missing.span = source_span("calls.incn", 5, 1);
    assert!(super::signature(&declarations, &function, &missing).is_err());
    plan.externals[1].span = span;
    assert!(validate(&plan).is_err());
    Ok(())
}

/// The lent list carrier is an input only of `lent_list`, of a generator expression's lifted step and of that step's
/// environment constructor; any other function, and any other pointer shape, refuses it.
#[test]
fn the_lent_list_carrier_is_an_input_of_generator_steps_only() {
    use super::signature_types::lent_list_input;
    let lent = Scalar::RawPointer(false, vec![Scalar::NativeSlice(vec![Scalar::String])]);
    for holder in [
        incan_mir_plan_native::plan::LENT_LIST_PATH,
        "__incan_generator_step_main",
        "__incan_generator_step_main_new",
    ] {
        assert!(lent_list_input(holder, &lent), "{holder}");
    }
    for holder in ["main", "helper", "incan_std_primitives::iter::borrowed_list"] {
        assert!(!lent_list_input(holder, &lent), "{holder}");
        assert!(!source_parameter_type(&lent), "{holder}");
    }
    for other in [
        Scalar::RawPointer(true, vec![Scalar::NativeSlice(vec![Scalar::String])]),
        Scalar::RawPointer(false, vec![Scalar::String]),
        Scalar::RawPointer(false, vec![Scalar::NativeSlice(vec![])]),
    ] {
        assert!(!lent_list_input("__incan_generator_step_main", &other), "{other:?}");
    }
}

/// Permanent frozen payloads implement Debug for entry reporting; an ordinary borrowed value remains refused.
fn validate_permanent_entry_errors() {
    use crate::plan::{Plan, PlanType};
    use incan_mir_plan_native::source_span;

    let plan = Plan::new(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        source_span("entry.incn", 1, 1),
    );
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    for error in [
        PlanType::StaticText,
        PlanType::StaticBytes,
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![PlanType::StaticText, PlanType::Int],
        ),
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenList).into(),
            vec![PlanType::StaticBytes],
        ),
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![PlanType::StaticText, PlanType::StaticBytes],
        ),
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenList).into(),
            vec![PlanType::FrozenCollection(
                collections::as_str(CollectionTypeId::FrozenDict).into(),
                vec![PlanType::StaticText, PlanType::Int],
            )],
        ),
    ] {
        assert!(super::entry_error(&declarations, &error));
    }
    for error in [
        PlanType::StringRef,
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![PlanType::StringRef, PlanType::Int],
        ),
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![PlanType::StaticText, PlanType::StringRef],
        ),
        PlanType::FrozenCollection(
            collections::as_str(CollectionTypeId::FrozenList).into(),
            vec![PlanType::FrozenCollection(
                collections::as_str(CollectionTypeId::FrozenDict).into(),
                vec![PlanType::StaticText, PlanType::StringRef],
            )],
        ),
    ] {
        assert!(!super::entry_error(&declarations, &error));
    }
}
