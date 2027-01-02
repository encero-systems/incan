//! Exact representation-operation comparisons over the same checked seed. These are migration baselines, not
//! producers: only this harness assembles a whole module to compare the independent native operations.

use super::{
    AbiV0RuntimeRequirement, BodyIrContext, BodyIrLoweringFacts, IncanPrimitiveType, IncanType,
    ProviderOperationCatalog, ast, bir, body_ir_module_identity, build_body_ir_module, build_module_seed,
    free_function_baseline, legacy_opaque_returns, legacy_source_comparison, legacy_union_layouts, lower_function_body,
    nominal_carriers, opaque_returns, representation_facts, retain_module_representations, shared_reads,
    source_comparison, trait_returns, trait_values, union_layouts, verify_free_function_inputs,
};
use crate::typechecker::{CheckedBodyInputError, TypeCheckInfo, TypeChecker};

mod alias_hand_over;
mod appended_bindings;
mod assertion_frames;
mod baselines;
mod borrowed_plans;
mod borrowed_values;
mod bound_branch_values;
mod bytes_joins;
mod callable_identities;
mod callable_values;
mod carriers;
mod class_inheritance;
mod enumeration_plans;
mod mutable_parameter_plans;

mod comparison;
mod const_text_members;
mod construction_order;
mod consumed_payloads;
mod decorator_calls;
mod deferred_default_frames;
mod dict_entries;
mod dict_items;
mod discarded_generic_calls;
mod entry_arguments;
mod equality;
mod field_hand_over;
mod generic_lookup_reads;
mod generic_method_enums;
mod hashed_loop_walks;
mod index_order;
mod later_clause_loans;
mod lazy_reader_moves;
mod lent_reads;
mod loop_form_table;
mod metadata;
mod module_path_newtypes;
mod named_payloads;
mod native_callbacks;
mod native_defaults;
mod native_payloads;
mod never_defaults;
mod never_operands;
mod partial_presets;
mod read_patterns;
mod rest_packs;
mod rust_callable_storage;
mod seed;
mod shared_loans;
mod static_generator_methods;
mod static_generator_reads;
mod static_loop_reads;
mod static_observer_reads;
mod static_reads;
mod static_slice_reads;
mod stored_collection_inputs;
mod stored_views;
mod string_conversion_adopters;
mod table_views;
mod text_path_views;
mod trait_adoptions;
mod union_enum_boundaries;
mod union_equality;
mod union_key_agreement;
mod union_narrowing;
mod value_enum_derives;
mod whole_lists;
mod writable_alias_copies;

use baselines::{assert_free_function_input_baseline, assert_settled_function_seeds, capture_module_baseline};
use carriers::{
    assert_builtin_method_identities, assert_checked_serde_derive_selection,
    assert_frozen_literal_bound_method_identity, assert_generic_newtype_provider_methods,
    assert_generic_view_carrier_storage, assert_independently_retained_newtype_return,
    assert_module_bodies_share_one_identity_map, assert_native_provider_field_layout,
    assert_nested_generic_static_call_arguments, assert_nested_generic_static_call_bound_mismatch,
    assert_nominal_carrier_maps_stay_shared, assert_package_provider_declaration_retains_own_carrier,
};
use comparison::assert_same_module;
use equality::assert_equality_contract;
use read_patterns::assert_declared_record_namespace;
pub(super) use seed::checked_seed;
use seed::checked_seed_with_standard;
use shared_loans::{
    assert_complete_shared_read_shapes, assert_lent_and_moved_read, assert_projected_shared_loans, assert_shared_loans,
};

/// Compare complete serialized bodies and ordered union layouts after independent local operations, including an
/// empty sibling, repeated shapes and nested callable unions. Ordered values and coordinates are never removed.
#[test]
fn local_representation_operations_match_module_passes() -> Result<(), Box<dyn std::error::Error>> {
    let source = "trait Readable:\n    def value(self) -> int: ...\n    def again(self) -> Self:\n        return self\nmodel Value with Readable:\n    number: int\n    def value(self) -> int:\n        return self.number\ndef make() -> Readable:\n    return Value(number=1)\ndef forward() -> Readable:\n    return make()\ndef through(value: Readable) -> int:\n    return value.value()\ndef first() -> int:\n    value = forward()\n    return value.again().value()\ndef sibling() -> int:\n    return 2\n";
    let (program, facts, mut seed) = checked_seed(source)?;
    let callable = super::IncanType::Function {
        params: Vec::new(),
        return_type: Box::new(super::IncanType::Primitive(super::IncanPrimitiveType::Int)),
    };
    let shape = super::IncanType::Generic {
        base: "Union".to_owned(),
        args: vec![
            callable.clone(),
            super::IncanType::Primitive(super::IncanPrimitiveType::Str),
        ],
    };
    let carriers = opaque_returns::collect(&seed, &facts);
    let legacy_carriers = legacy_opaque_returns::collect(&seed, &facts);
    assert_eq!(carriers.len(), 1);
    let mut expected = seed.clone();
    super::legacy_trait_values::retain_inputs(&mut expected, &program, &facts, &[]);
    let selected = std::collections::HashSet::new();
    super::trait_values::retain_inputs(&mut seed, &program, &facts, Default::default(), &selected);
    assert_same_module(&expected, &seed)?;
    let through = seed
        .bodies
        .iter()
        .find(|body| body.name == "through")
        .ok_or("missing trait input body")?;
    assert_eq!(through.type_parameters.len(), 1);
    assert!(matches!(through.params[0].ty, super::IncanType::TypeVar(_)));
    super::legacy_trait_returns::retain_returns(&mut expected, &program, &facts, &[]);
    super::trait_returns::retain_returns(&mut seed, &program, &facts, Default::default(), &selected);
    assert_same_module(&expected, &seed)?;
    let forward = seed
        .bodies
        .iter()
        .find(|body| body.name == "forward")
        .ok_or("missing trait return body")?;
    assert!(matches!(&forward.return_type, super::IncanType::Named(name)
        if forward.named_type_identities.get(name).is_some_and(|identity| identity.declaration_name == "Value")));
    legacy_opaque_returns::retain(&mut expected, &legacy_carriers);
    for body in &mut seed.bodies {
        opaque_returns::retain_body(body, &carriers);
    }
    assert_same_module(&expected, &seed)?;

    seed.bodies
        .iter_mut()
        .find(|body| body.name == "first")
        .ok_or("missing first body")?
        .return_type = super::IncanType::Tuple(vec![shape.clone(), shape.clone()]);
    seed.nominal_declarations[0].field_types = vec![shape.clone()];
    seed.bodies
        .iter_mut()
        .find(|body| body.name == "sibling")
        .ok_or("missing sibling body")?
        .return_type = super::IncanType::Generic {
        base: "Union".to_owned(),
        args: vec![shape, callable],
    };

    assert_union_layouts_match(&seed)?;

    assert!(union_layouts::storage_types(std::iter::empty()).is_empty());
    assert_settled_function_seeds()?;
    assert_free_function_input_baseline()?;
    assert_shared_loans()?;
    assert_projected_shared_loans()?;
    assert_complete_shared_read_shapes()?;
    assert_lent_and_moved_read()?;
    assert_equality_contract()?;
    assert_builtin_method_identities()?;
    assert_checked_serde_derive_selection()?;
    assert_generic_view_carrier_storage()?;
    assert_nested_generic_static_call_arguments()?;
    assert_frozen_literal_bound_method_identity()?;
    assert_native_provider_field_layout()?;
    assert_declared_record_namespace()?;
    assert_independently_retained_newtype_return()?;
    assert_generic_newtype_provider_methods()?;
    assert_nested_generic_static_call_bound_mismatch()?;
    assert_nominal_carrier_maps_stay_shared()?;
    assert_package_provider_declaration_retains_own_carrier()?;
    assert_module_bodies_share_one_identity_map()?;
    let mut changed = seed.clone();
    changed.bodies[0].native_attributes.push(bir::NativeAttribute {
        path: "selected::attribute".to_owned(),
        arguments: Vec::new(),
    });
    assert_eq!(postcard::to_stdvec(&seed)?, postcard::to_stdvec(&changed)?);
    let difference = assert_same_module(&seed, &changed)
        .err()
        .ok_or("baseline omitted an invocation-only field")?;
    assert!(difference.to_string().contains("native_attributes"));
    Ok(())
}

/// Union layouts collected independently from each body and nominal storage type equal the module pass's ordered
/// native union declarations.
fn assert_union_layouts_match(seed: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let mut legacy = seed.clone();
    legacy_union_layouts::retain(&mut legacy);
    let mut independent = Vec::new();
    for body in &seed.bodies {
        union_layouts::append_types(&mut independent, union_layouts::body_types(body));
    }
    for owner in &seed.nominal_declarations {
        union_layouts::append_types(&mut independent, union_layouts::storage_types(owner.field_types.iter()));
    }
    let independent = independent
        .into_iter()
        .filter_map(union_layouts::layout)
        .collect::<Vec<_>>();
    assert_eq!(
        postcard::to_stdvec(&legacy.native_union_declarations)?,
        postcard::to_stdvec(&independent)?
    );
    assert_eq!(independent.len(), 2);
    Ok(())
}

mod mixed_carriers;
